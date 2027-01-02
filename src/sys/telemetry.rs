//! Windows background bridge that reads live sim telemetry (Assetto Corsa / ACC / AC Evo,
//! BeamNG.drive, Project CARS 1–3 / AMS2, ETS2 / ATS) and streams it at 60 Hz to a FlatShift
//! Active FFB shifter over USB serial — with zero SimHub required.
//!
//! Dormant until enabled (`enabled == false` -> 0% CPU, 0 COM ports held). Automatically releases
//! the COM port when paused (e.g., while the FlatShift Configurator is open).

use std::collections::VecDeque;
use std::net::UdpSocket;
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Devices::Communication::{
    COMMTIMEOUTS, DCB, DCB_PARITY, DCB_STOP_BITS, PURGE_RXCLEAR, PURGE_TXCLEAR, PurgeComm, SetCommState,
    SetCommTimeouts,
};
use windows::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE, HANDLE};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_NONE, OPEN_EXISTING, ReadFile, WriteFile,
};
use windows::Win32::System::Memory::{FILE_MAP_READ, MapViewOfFile, OpenFileMappingW, UnmapViewOfFile};
use windows::Win32::System::Registry::{
    HKEY, HKEY_LOCAL_MACHINE, KEY_READ, REG_SZ, REG_VALUE_TYPE, RegCloseKey, RegEnumValueW, RegOpenKeyExW,
};
use windows::core::PWSTR;

use crate::core::config::TelemetrySettings;
use crate::core::telemetry::{
    FlatShiftFfbConfig, FlatShiftHello, TelemetryFrame, parse_ac_physics, parse_beamng_outgauge, parse_flatshift_cfg,
    parse_flatshift_hello, parse_pcars2_shm, parse_scs_shm,
};

use super::{Handle, Wide, text};

/// Live telemetry & FlatShift shifter state displayed in the Addons page.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TelemetryLive {
    pub active: bool,
    pub paused: bool,
    pub frame: TelemetryFrame,
    pub game_live: bool,
    pub port: Option<String>,
    pub board: Option<FlatShiftHello>,
    pub ffb_cfg: Option<FlatShiftFfbConfig>,
    pub available_ports: Vec<String>,
    pub note: String,
}

struct Shared {
    settings: TelemetrySettings,
    paused: bool,
    stop: bool,
    commands: VecDeque<String>,
    rescan_ports: bool,
    live: TelemetryLive,
}

/// Manages the dormant-until-enabled telemetry & FlatShift shifter background thread.
pub struct TelemetryBridge {
    shared: Arc<(Mutex<Shared>, Condvar)>,
    thread: Option<thread::JoinHandle<()>>,
}

impl TelemetryBridge {
    pub fn new(settings: TelemetrySettings, wake: Arc<dyn Fn() + Send + Sync>) -> Self {
        let shared = Arc::new((
            Mutex::new(Shared {
                settings,
                paused: false,
                stop: false,
                commands: VecDeque::new(),
                rescan_ports: true,
                live: TelemetryLive::default(),
            }),
            Condvar::new(),
        ));
        let worker_shared = shared.clone();
        let thread = thread::Builder::new().name("shifter-telemetry".into()).spawn(move || {
            run_worker(worker_shared, wake);
        });
        Self { shared, thread: thread.ok() }
    }

    pub fn configure(&self, settings: TelemetrySettings) {
        let (lock, cv) = &*self.shared;
        let mut s = lock.lock().unwrap_or_else(|p| p.into_inner());
        if s.settings != settings {
            s.settings = settings;
            s.rescan_ports = true;
            cv.notify_all();
        }
    }

    pub fn set_paused(&self, paused: bool) {
        let (lock, cv) = &*self.shared;
        let mut s = lock.lock().unwrap_or_else(|p| p.into_inner());
        if s.paused != paused {
            s.paused = paused;
            s.live.paused = paused;
            if !paused {
                s.rescan_ports = true;
            }
            cv.notify_all();
        }
    }

    pub fn send_command(&self, cmd: impl Into<String>) {
        let (lock, cv) = &*self.shared;
        let mut s = lock.lock().unwrap_or_else(|p| p.into_inner());
        s.commands.push_back(cmd.into());
        cv.notify_all();
    }

    pub fn request_rescan(&self) {
        let (lock, cv) = &*self.shared;
        let mut s = lock.lock().unwrap_or_else(|p| p.into_inner());
        s.rescan_ports = true;
        cv.notify_all();
    }

    pub fn live(&self) -> TelemetryLive {
        let (lock, _) = &*self.shared;
        lock.lock().unwrap_or_else(|p| p.into_inner()).live.clone()
    }
}

impl Drop for TelemetryBridge {
    fn drop(&mut self) {
        {
            let (lock, cv) = &*self.shared;
            let mut s = lock.lock().unwrap_or_else(|p| p.into_inner());
            s.stop = true;
            cv.notify_all();
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

fn run_worker(shared: Arc<(Mutex<Shared>, Condvar)>, wake: Arc<dyn Fn() + Send + Sync>) {
    let mut serial: Option<FlatShiftPort> = None;
    let mut udp: Option<(u16, UdpSocket)> = None;
    let mut beamng_peak_rpm = 0u16;
    let mut last_beamng: Option<(TelemetryFrame, Instant)> = None;
    let mut last_probe = Instant::now() - Duration::from_secs(10);
    let mut last_ports_check = Instant::now() - Duration::from_secs(10);
    let mut ac_last_pkt = 0i32;
    let mut ac_last_change = Instant::now() - Duration::from_secs(10);
    let mut last_ui_notify = Instant::now() - Duration::from_secs(1);

    loop {
        let (settings, paused, stop, commands, rescan) = {
            let (lock, cv) = &*shared;
            let mut s = lock.lock().unwrap_or_else(|p| p.into_inner());
            while !s.stop && (!s.settings.enabled || s.paused) {
                // Dormant or paused: drop COM port & UDP socket immediately so Web Serial has 100% access!
                if serial.is_some() || udp.is_some() {
                    serial = None;
                    udp = None;
                }
                let changed = s.live.active || s.live.port.is_some() || s.live.paused != s.paused;
                s.live.active = false;
                s.live.paused = s.paused;
                s.live.game_live = false;
                s.live.port = None;
                s.live.note = if s.paused {
                    "Paused while FlatShift Configurator is open.".into()
                } else {
                    "Off — uses zero CPU and holds no serial ports.".into()
                };
                if changed {
                    wake();
                }
                s = cv.wait(s).unwrap_or_else(|p| p.into_inner());
            }
            if s.stop {
                break;
            }
            let cmds: Vec<String> = s.commands.drain(..).collect();
            let rescan = std::mem::take(&mut s.rescan_ports);
            (s.settings.clone(), s.paused, s.stop, cmds, rescan)
        };
        if stop || paused {
            continue;
        }

        // Refresh COM port list every 2 seconds (or on rescan).
        let now = Instant::now();
        let mut ports_now = None;
        if rescan || now.duration_since(last_ports_check) >= Duration::from_secs(2) {
            last_ports_check = now;
            ports_now = Some(list_com_ports());
        }

        // Reconnect if manual port setting changed.
        if let Some(ref open) = serial
            && !settings.com_port.is_empty()
            && !open.port.eq_ignore_ascii_case(&settings.com_port)
        {
            serial = None;
        }

        // Discover/open FlatShift COM port every 2.5 seconds if not yet connected.
        if serial.is_none() && (rescan || now.duration_since(last_probe) >= Duration::from_millis(2500)) {
            last_probe = now;
            let ports = ports_now.clone().unwrap_or_else(list_com_ports);
            serial = connect_flatshift(&ports, &settings.com_port);
        }

        // Execute any queued quick-commands (e.g., profile switch, H↔Seq, test thonk, zero neutral).
        if let Some(ref mut port) = serial {
            for cmd in commands {
                if !port.send_line(&cmd) {
                    serial = None;
                    break;
                }
                if cmd.starts_with("set ") || cmd.starts_with("ffb ") {
                    let _ = port.send_line("?");
                    port.drain_replies(Duration::from_millis(45));
                }
            }
        }

        // Ensure BeamNG OutGauge UDP socket is bound on the configured port.
        if udp.as_ref().is_none_or(|(p, _)| *p != settings.beamng_port) {
            udp = UdpSocket::bind(("127.0.0.1", settings.beamng_port)).ok().and_then(|sock| {
                sock.set_nonblocking(true).ok()?;
                Some((settings.beamng_port, sock))
            });
            beamng_peak_rpm = 0;
        }

        // Drain UDP socket (BeamNG.drive OutGauge).
        if let Some((_, ref sock)) = udp {
            let mut pkt = [0u8; 256];
            while let Ok(n) = sock.recv(&mut pkt) {
                if let Some(frame) = parse_beamng_outgauge(&pkt[..n], &mut beamng_peak_rpm) {
                    last_beamng = Some((frame, now));
                }
            }
        }

        // Probe shared-memory games (AC/ACC/AC Evo -> PCARS2/AMS2 -> ETS2/ATS) then fallback to BeamNG UDP.
        let active_frame =
            read_ac(&mut ac_last_pkt, &mut ac_last_change, now).or_else(read_pcars2).or_else(read_scs).or_else(|| {
                last_beamng.as_ref().filter(|(_, ts)| now.duration_since(*ts) < Duration::from_secs(2)).map(|(f, _)| *f)
            });

        // Stream live `sim ...` frame to the connected FlatShift FFB shifter!
        if let (Some(frame), Some(port)) = (active_frame, serial.as_mut()) {
            let line = frame.format_sim_line(settings.invert_clutch);
            if !port.write_raw(line.as_bytes()) {
                serial = None;
            }
        }

        // Publish updated live state to UI.
        {
            let (lock, _) = &*shared;
            let mut s = lock.lock().unwrap_or_else(|p| p.into_inner());
            let prev_game = s.live.frame.game;
            let prev_port = s.live.port.clone();
            let prev_cfg = s.live.ffb_cfg;

            s.live.active = true;
            s.live.paused = false;
            if let Some(ports) = ports_now {
                s.live.available_ports = ports;
            }
            if let Some(frame) = active_frame {
                s.live.frame = frame;
                s.live.game_live = true;
            } else {
                s.live.frame = TelemetryFrame::default();
                s.live.game_live = false;
            }
            if let Some(ref p) = serial {
                s.live.port = Some(p.port.clone());
                s.live.board = Some(p.hello.clone());
                s.live.ffb_cfg = p.cfg;
                s.live.note = if s.live.game_live {
                    format!("Streaming {} at 60 Hz to {} ({}).", s.live.frame.game.label(), p.hello.name, p.port)
                } else {
                    format!("Connected to {} ({}). Waiting for a game…", p.hello.name, p.port)
                };
            } else {
                s.live.port = None;
                s.live.board = None;
                s.live.ffb_cfg = None;
                s.live.note = if settings.com_port.is_empty() {
                    "Looking for a FlatShift FFB shifter on USB…".into()
                } else {
                    format!("Waiting for FlatShift on {}…", settings.com_port)
                };
            }

            let important_change =
                prev_game != s.live.frame.game || prev_port != s.live.port || prev_cfg != s.live.ffb_cfg;
            if important_change || (s.live.game_live && now.duration_since(last_ui_notify) >= Duration::from_millis(50))
            {
                last_ui_notify = now;
                wake();
            }
        }

        // 60 Hz when a game is active, gentle 4 Hz idle poll when no game is running.
        let pace = if active_frame.is_some() { Duration::from_millis(16) } else { Duration::from_millis(250) };
        let (lock, cv) = &*shared;
        let guard = lock.lock().unwrap_or_else(|p| p.into_inner());
        if !guard.stop && guard.commands.is_empty() && !guard.rescan_ports {
            let _ = cv.wait_timeout(guard, pace);
        }
    }
}

// ------------------------------------------------------------------ Windows Shared Memory Readers

fn read_shm<T>(name: &str, size: usize, parse: impl FnOnce(&[u8]) -> Option<T>) -> Option<T> {
    let wide = Wide::new(name);
    // SAFETY: read-only mapping of an existing game-owned shared memory section; unmapped before return.
    unsafe {
        let mapping = OpenFileMappingW(FILE_MAP_READ.0, false, wide.ptr()).ok()?;
        let _guard = Handle(mapping);
        let view = MapViewOfFile(mapping, FILE_MAP_READ, 0, 0, size);
        if view.Value.is_null() {
            return None;
        }
        let slice = std::slice::from_raw_parts(view.Value.cast::<u8>(), size);
        let out = parse(slice);
        let _ = UnmapViewOfFile(view);
        out
    }
}

fn read_ac(last_pkt: &mut i32, last_change: &mut Instant, now: Instant) -> Option<TelemetryFrame> {
    let mut stat_buf = [0u8; 420];
    let has_stat = read_shm(r"Local\acpmf_static", 420, |s| {
        stat_buf.copy_from_slice(s);
        Some(())
    })
    .is_some();

    read_shm(r"Local\acpmf_physics", 372, |phys| {
        let pkt = i32::from_le_bytes(phys[0..4].try_into().ok()?);
        if pkt <= 0 {
            return None;
        }
        if pkt != *last_pkt {
            *last_pkt = pkt;
            *last_change = now;
        } else if now.duration_since(*last_change) > Duration::from_secs(3) {
            return None;
        }
        parse_ac_physics(phys, has_stat.then_some(&stat_buf[..]))
    })
}

fn read_pcars2() -> Option<TelemetryFrame> {
    read_shm("$pcars2$", 6884, parse_pcars2_shm)
}

fn read_scs() -> Option<TelemetryFrame> {
    read_shm(r"Local\SCSTelemetry", 992, parse_scs_shm)
}

// ------------------------------------------------------------------ Windows COM Port Discovery & I/O

pub fn list_com_ports() -> Vec<String> {
    let mut out = Vec::new();
    let subkey = Wide::new(r"HARDWARE\DEVICEMAP\SERIALCOMM");
    let mut key = HKEY::default();
    // SAFETY: read-only enumeration of HKLM\HARDWARE\DEVICEMAP\SERIALCOMM.
    unsafe {
        if RegOpenKeyExW(HKEY_LOCAL_MACHINE, subkey.ptr(), Some(0), KEY_READ, &mut key).is_err() {
            return out;
        }
        let mut idx = 0u32;
        let mut name_buf = [0u16; 256];
        let mut data_buf = [0u8; 128];
        loop {
            let mut name_len = name_buf.len() as u32;
            let mut data_len = data_buf.len() as u32;
            let mut kind = 0u32;
            let status = RegEnumValueW(
                key,
                idx,
                Some(PWSTR(name_buf.as_mut_ptr())),
                &mut name_len,
                None,
                Some(&mut kind),
                Some(data_buf.as_mut_ptr()),
                Some(&mut data_len),
            );
            if status.is_err() {
                break;
            }
            idx += 1;
            if REG_VALUE_TYPE(kind) == REG_SZ && data_len >= 2 {
                let words: Vec<u16> =
                    data_buf[..data_len as usize].as_chunks::<2>().0.iter().copied().map(u16::from_le_bytes).collect();
                let port = text(&words);
                if port.starts_with("COM") {
                    out.push(port);
                }
            }
        }
        let _ = RegCloseKey(key);
    }
    out.sort_by_key(|p| p.trim_start_matches("COM").parse::<u32>().unwrap_or(999));
    out
}

struct FlatShiftPort {
    port: String,
    handle: Handle,
    hello: FlatShiftHello,
    cfg: Option<FlatShiftFfbConfig>,
    rx_buf: String,
}

impl FlatShiftPort {
    fn open(port: &str) -> Option<Self> {
        let dev = Wide::new(format!(r"\\.\{port}"));
        // SAFETY: opens the serial port with non-blocking short timeouts and 115200 8N1.
        let handle = unsafe {
            let raw = CreateFileW(
                dev.ptr(),
                (GENERIC_READ | GENERIC_WRITE).0,
                FILE_SHARE_NONE,
                None,
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                None,
            )
            .ok()?;
            let h = Handle(raw);
            configure_port(h.0)?;
            h
        };
        let mut p =
            Self { port: port.to_string(), handle, hello: FlatShiftHello::default(), cfg: None, rx_buf: String::new() };
        // Query board identity cleanly.
        if !p.send_line("?") {
            return None;
        }
        p.drain_replies(Duration::from_millis(280));
        if p.hello.board.is_empty() {
            return None;
        }
        Some(p)
    }

    fn write_raw(&self, data: &[u8]) -> bool {
        let mut written = 0u32;
        // SAFETY: valid handle & byte slice.
        unsafe { WriteFile(self.handle.0, Some(data), Some(&mut written), None).is_ok() }
    }

    fn send_line(&self, line: &str) -> bool {
        let full = format!("{line}\n");
        self.write_raw(full.as_bytes())
    }

    fn drain_replies(&mut self, wait: Duration) {
        let deadline = Instant::now() + wait;
        let mut chunk = [0u8; 512];
        while Instant::now() < deadline {
            let mut got = 0u32;
            // SAFETY: valid handle & stack buffer.
            let ok = unsafe { ReadFile(self.handle.0, Some(&mut chunk), Some(&mut got), None).is_ok() };
            if !ok {
                break;
            }
            if got == 0 {
                if !self.hello.board.is_empty() && self.cfg.is_some() {
                    break;
                }
                thread::sleep(Duration::from_millis(10));
                continue;
            }
            self.rx_buf.push_str(&String::from_utf8_lossy(&chunk[..got as usize]));
            while let Some(nl) = self.rx_buf.find('\n') {
                let line = self.rx_buf[..nl].trim().to_string();
                self.rx_buf.drain(..=nl);
                if let Some(h) = parse_flatshift_hello(&line) {
                    self.hello = h;
                } else if let Some(c) = parse_flatshift_cfg(&line) {
                    self.cfg = Some(c);
                }
            }
        }
    }
}

unsafe fn configure_port(handle: HANDLE) -> Option<()> {
    // SAFETY: caller passes an open COM handle; DCB & COMMTIMEOUTS are POD structs.
    unsafe {
        let mut dcb = DCB { DCBlength: size_of::<DCB>() as u32, ..Default::default() };
        dcb.BaudRate = 115_200;
        dcb.ByteSize = 8;
        dcb.Parity = DCB_PARITY(0);
        dcb.StopBits = DCB_STOP_BITS(0);
        // Enable DTR (bit 4 = 1) so USB CDC boards (ESP32-S3 / Pro Micro) stream serial replies.
        dcb._bitfield = 1 | (1 << 4);
        let _ = SetCommState(handle, &dcb);
        let timeouts = COMMTIMEOUTS {
            ReadIntervalTimeout: u32::MAX,
            ReadTotalTimeoutMultiplier: 0,
            ReadTotalTimeoutConstant: 0,
            WriteTotalTimeoutMultiplier: 0,
            WriteTotalTimeoutConstant: 60,
        };
        let _ = SetCommTimeouts(handle, &timeouts);
        let _ = PurgeComm(handle, PURGE_RXCLEAR | PURGE_TXCLEAR);
    }
    Some(())
}

fn connect_flatshift(ports: &[String], preferred: &str) -> Option<FlatShiftPort> {
    if !preferred.is_empty() {
        return FlatShiftPort::open(preferred);
    }
    let mut fallback = None;
    for port in ports {
        if let Some(found) = FlatShiftPort::open(port) {
            if found.hello.ffb_enabled {
                return Some(found);
            }
            if found.hello.ffb_capable && fallback.is_none() {
                fallback = Some(found);
            }
        }
    }
    fallback
}
