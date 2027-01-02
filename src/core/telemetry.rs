//! Built-in sim telemetry decoders and FlatShift serial protocol helpers.
//!
//! Reads live RPM, redline, clutch, throttle, speed, and gear from:
//! - Assetto Corsa / ACC / AC Evo (`Local\acpmf_physics` + `Local\acpmf_static`)
//! - BeamNG.drive (OutGauge UDP, default port 4444)
//! - Project CARS 1/2/3 & Automobilista 2 (`$pcars2$`)
//! - Euro Truck Simulator 2 / American Truck Simulator (`Local\SCSTelemetry`)
//!
//! Formats each frame into FlatShift's `sim <rpm> <redline> <clutch> <throttle> <speed> <gear> <flags>\n`
//! line so the ESP32-S3 Active FFB shifter works without SimHub.

use serde_json::Value;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SimGame {
    #[default]
    None,
    AssettoCorsa,
    BeamNg,
    ProjectCars,
    Ets2,
}

impl SimGame {
    pub const fn label(self) -> &'static str {
        match self {
            Self::None => "No game running",
            Self::AssettoCorsa => "Assetto Corsa",
            Self::BeamNg => "BeamNG.drive",
            Self::ProjectCars => "Project CARS / AMS2",
            Self::Ets2 => "ETS2 / ATS",
        }
    }
}

/// Normalized vehicle telemetry sent to a FlatShift Active FFB shifter.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TelemetryFrame {
    pub game: SimGame,
    pub rpm: u16,
    pub redline: u16,
    /// 0 = released (engaged), 100 = fully pressed (disengaged).
    pub clutch_pct: u8,
    /// 0..=100 %.
    pub throttle_pct: u8,
    pub speed_kmh: u16,
    /// -1 = Reverse, 0 = Neutral, 1..=16 = forward gears.
    pub gear: i8,
    /// Bit 0: dogbox (no clutch needed on lift), Bit 1: force sequential.
    pub flags: u8,
}

impl TelemetryFrame {
    /// Serializes to the exact command understood by FlatShift `v0.11+` (`app.h` / `ffb_engine.h`).
    pub fn format_sim_line(&self, invert_clutch: bool) -> String {
        let clutch = if invert_clutch { 100u8.saturating_sub(self.clutch_pct) } else { self.clutch_pct };
        let redline = self.redline.max(1000);
        format!(
            "sim {} {} {} {} {} {} {}\n",
            self.rpm, redline, clutch, self.throttle_pct, self.speed_kmh, self.gear, self.flags
        )
    }

    pub fn gear_label(self) -> String {
        match self.gear {
            g if g < 0 => "R".into(),
            0 => "N".into(),
            g => g.to_string(),
        }
    }
}

/// Identity reported by a FlatShift board in response to `?`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FlatShiftHello {
    pub name: String,
    pub board: String,
    pub version: String,
    pub ffb_capable: bool,
    pub ffb_enabled: bool,
}

/// Active FFB settings reported by a FlatShift board in its `cfg` JSON line.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FlatShiftFfbConfig {
    pub enabled: bool,
    pub profile: u8,
    pub gain: u8,
    pub max_pwm: u8,
    pub sequential: bool,
}

pub fn parse_flatshift_hello(line: &str) -> Option<FlatShiftHello> {
    let v: Value = serde_json::from_str(line.trim()).ok()?;
    if v["t"].as_str()? != "hello" || v["fw"].as_str()? != "FlatShift" {
        return None;
    }
    let board = v["board"].as_str().unwrap_or("Board").to_string();
    let name = v["name"].as_str().filter(|s| !s.is_empty()).unwrap_or("FlatShift").to_string();
    let version = v["ver"].as_str().unwrap_or("").to_string();
    let ffb_enabled = v["ffb"].as_u64().unwrap_or(0) != 0;
    let ffb_capable = v["ffb_cap"].as_u64().unwrap_or(u64::from(ffb_enabled)) != 0;
    Some(FlatShiftHello { name, board, version, ffb_capable, ffb_enabled })
}

pub fn parse_flatshift_cfg(line: &str) -> Option<FlatShiftFfbConfig> {
    let v: Value = serde_json::from_str(line.trim()).ok()?;
    if v["t"].as_str()? != "cfg" {
        return None;
    }
    let enabled = v["ffb_en"].as_u64().unwrap_or(0) != 0;
    let profile = v["ffb_prof"].as_u64().unwrap_or(2).min(3) as u8;
    let gain = v["ffb_gain"].as_u64().unwrap_or(80).min(100) as u8;
    let max_pwm = v["ffb_max"].as_u64().unwrap_or(38).clamp(15, 95) as u8;
    let sequential = v["ffb_seq"].as_u64().unwrap_or(0) != 0;
    Some(FlatShiftFfbConfig { enabled, profile, gain, max_pwm, sequential })
}

// ------------------------------------------------------------------ Binary parsers

fn read_i32(buf: &[u8], off: usize) -> Option<i32> {
    Some(i32::from_le_bytes(buf.get(off..off + 4)?.try_into().ok()?))
}

fn read_u32(buf: &[u8], off: usize) -> Option<u32> {
    Some(u32::from_le_bytes(buf.get(off..off + 4)?.try_into().ok()?))
}

fn read_f32(buf: &[u8], off: usize) -> Option<f32> {
    let v = f32::from_le_bytes(buf.get(off..off + 4)?.try_into().ok()?);
    v.is_finite().then_some(v)
}

fn pct(unit: f32) -> u8 {
    (unit.clamp(0.0, 1.0) * 100.0).round() as u8
}

/// Assetto Corsa / ACC / AC Evo (`Local\acpmf_physics` + optional `Local\acpmf_static`).
/// Verified layout (`Pack = 4`):
/// - physics: `packetId@0`, `gas@4`, `gear@16` (0=R, 1=N, 2=1st), `rpms@20`, `speedKmh@28`, `clutch@364`
/// - static: `maxRpm@412`
pub fn parse_ac_physics(phys: &[u8], stat: Option<&[u8]>) -> Option<TelemetryFrame> {
    if phys.len() < 368 {
        return None;
    }
    let packet_id = read_i32(phys, 0)?;
    if packet_id <= 0 {
        return None;
    }
    let gas = read_f32(phys, 4)?;
    let raw_gear = read_i32(phys, 16)?;
    let rpms = read_i32(phys, 20)?;
    let speed_kmh = read_f32(phys, 28)?;
    let clutch = read_f32(phys, 364)?;
    let max_rpm = stat.and_then(|s| read_i32(s, 412)).filter(|&r| r >= 1000).unwrap_or(7500);

    Some(TelemetryFrame {
        game: SimGame::AssettoCorsa,
        rpm: rpms.clamp(0, 25000) as u16,
        redline: max_rpm.clamp(1000, 25000) as u16,
        clutch_pct: pct(clutch),
        throttle_pct: pct(gas),
        speed_kmh: speed_kmh.abs().clamp(0.0, 600.0).round() as u16,
        gear: (raw_gear - 1).clamp(-1, 16) as i8,
        flags: 0,
    })
}

/// BeamNG.drive OutGauge UDP packet (92 or 96 bytes).
/// Verified offsets: `gear@10` (0=R, 1=N, 2=1st), `speed@12` (m/s), `rpm@16`, `throttle@56`, `clutch@64`.
pub fn parse_beamng_outgauge(pkt: &[u8], peak_rpm: &mut u16) -> Option<TelemetryFrame> {
    if pkt.len() < 92 {
        return None;
    }
    let raw_gear = pkt[10];
    let speed_ms = read_f32(pkt, 12)?;
    let rpm_f = read_f32(pkt, 16)?;
    let throttle = read_f32(pkt, 56)?;
    let clutch = read_f32(pkt, 64)?;

    let rpm = rpm_f.clamp(0.0, 25000.0).round() as u16;
    if rpm > *peak_rpm {
        *peak_rpm = rpm;
    }
    let redline = (*peak_rpm).max(6500);
    let gear = match raw_gear {
        0 => -1,
        1 => 0,
        g => (i16::from(g) - 1).clamp(1, 16) as i8,
    };

    Some(TelemetryFrame {
        game: SimGame::BeamNg,
        rpm,
        redline,
        clutch_pct: pct(clutch),
        throttle_pct: pct(throttle),
        speed_kmh: (speed_ms.abs() * 3.6).clamp(0.0, 600.0).round() as u16,
        gear,
        flags: 0,
    })
}

/// Project CARS 1/2/3 & Automobilista 2 (`$pcars2$` shared memory).
/// Verified offsets (`ParticipantInfo = 100 B * 64`):
/// `mVersion@0`, `mGameState@8`, `mSpeed@6848` (m/s), `mRpm@6852`, `mMaxRPM@6856`,
/// `mThrottle@6864`, `mClutch@6868`, `mGear@6876` (-1=R, 0=N, 1+=fwd).
pub fn parse_pcars2_shm(buf: &[u8]) -> Option<TelemetryFrame> {
    if buf.len() < 6880 {
        return None;
    }
    let version = read_u32(buf, 0)?;
    let game_state = read_u32(buf, 8)?;
    // 2 = GAME_INGAME_PLAYING
    if version == 0 || game_state != 2 {
        return None;
    }
    let speed_ms = read_f32(buf, 6848)?;
    let rpm_f = read_f32(buf, 6852)?;
    let max_rpm_f = read_f32(buf, 6856)?;
    let throttle = read_f32(buf, 6864)?;
    let clutch = read_f32(buf, 6868)?;
    let gear = read_i32(buf, 6876)?;

    let redline = if max_rpm_f >= 1000.0 { max_rpm_f.clamp(1000.0, 25000.0).round() as u16 } else { 7500 };

    Some(TelemetryFrame {
        game: SimGame::ProjectCars,
        rpm: rpm_f.clamp(0.0, 25000.0).round() as u16,
        redline,
        clutch_pct: pct(clutch),
        throttle_pct: pct(throttle),
        speed_kmh: (speed_ms.abs() * 3.6).clamp(0.0, 600.0).round() as u16,
        gear: gear.clamp(-1, 16) as i8,
        flags: 0,
    })
}

/// Euro Truck Simulator 2 / American Truck Simulator (`Local\SCSTelemetry` via `scs-sdk-plugin`).
/// Verified offsets (`scs-telemetry-common.hpp`):
/// `sdkActive@0`, `gear@504`, `engineRpmMax@740`, `speed@948` (m/s), `engineRpm@952`,
/// `userThrottle@960`, `userClutch@968`, `gameThrottle@976`, `gameClutch@984`.
pub fn parse_scs_shm(buf: &[u8]) -> Option<TelemetryFrame> {
    if buf.len() < 988 || buf[0] == 0 {
        return None;
    }
    let gear = read_i32(buf, 504)?;
    let max_rpm_f = read_f32(buf, 740)?;
    let speed_ms = read_f32(buf, 948)?;
    let rpm_f = read_f32(buf, 952)?;
    let user_throttle = read_f32(buf, 960)?;
    let user_clutch = read_f32(buf, 968)?;
    let game_throttle = read_f32(buf, 976)?;
    let game_clutch = read_f32(buf, 984)?;

    let throttle = user_throttle.max(game_throttle);
    let clutch = user_clutch.max(game_clutch);
    let redline = if max_rpm_f >= 1000.0 { max_rpm_f.clamp(1000.0, 6000.0).round() as u16 } else { 2500 };

    Some(TelemetryFrame {
        game: SimGame::Ets2,
        rpm: rpm_f.clamp(0.0, 10000.0).round() as u16,
        redline,
        clutch_pct: pct(clutch),
        throttle_pct: pct(throttle),
        speed_kmh: (speed_ms.abs() * 3.6).clamp(0.0, 300.0).round() as u16,
        gear: gear.clamp(-1, 16) as i8,
        flags: 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put_i32(buf: &mut [u8], off: usize, v: i32) {
        buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
    }
    fn put_u32(buf: &mut [u8], off: usize, v: u32) {
        buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
    }
    fn put_f32(buf: &mut [u8], off: usize, v: f32) {
        buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
    }

    #[test]
    fn parses_assetto_corsa_shared_memory() {
        let mut phys = vec![0u8; 400];
        let mut stat = vec![0u8; 440];
        put_i32(&mut phys, 0, 42);
        put_f32(&mut phys, 4, 0.78);
        put_i32(&mut phys, 16, 4); // 3rd gear (0=R, 1=N, 2=1st, 3=2nd, 4=3rd)
        put_i32(&mut phys, 20, 5600);
        put_f32(&mut phys, 28, 124.6);
        put_f32(&mut phys, 364, 0.25);
        put_i32(&mut stat, 412, 8200);

        let frame = parse_ac_physics(&phys, Some(&stat)).unwrap();
        assert_eq!(frame.game, SimGame::AssettoCorsa);
        assert_eq!(frame.rpm, 5600);
        assert_eq!(frame.redline, 8200);
        assert_eq!(frame.clutch_pct, 25);
        assert_eq!(frame.throttle_pct, 78);
        assert_eq!(frame.speed_kmh, 125);
        assert_eq!(frame.gear, 3);
        assert_eq!(frame.format_sim_line(false), "sim 5600 8200 25 78 125 3 0\n");
        assert_eq!(frame.format_sim_line(true), "sim 5600 8200 75 78 125 3 0\n");
    }

    #[test]
    fn parses_beamng_outgauge_packet() {
        let mut pkt = vec![0u8; 92];
        pkt[10] = 3; // 2nd gear
        put_f32(&mut pkt, 12, 25.0); // 90 km/h
        put_f32(&mut pkt, 16, 4320.4);
        put_f32(&mut pkt, 56, 0.65);
        put_f32(&mut pkt, 64, 0.90);

        let mut peak = 0u16;
        let frame = parse_beamng_outgauge(&pkt, &mut peak).unwrap();
        assert_eq!(frame.game, SimGame::BeamNg);
        assert_eq!(frame.rpm, 4320);
        assert_eq!(frame.redline, 6500);
        assert_eq!(frame.clutch_pct, 90);
        assert_eq!(frame.throttle_pct, 65);
        assert_eq!(frame.speed_kmh, 90);
        assert_eq!(frame.gear, 2);
        assert_eq!(frame.gear_label(), "2");

        pkt[10] = 0; // Reverse
        let rev = parse_beamng_outgauge(&pkt, &mut peak).unwrap();
        assert_eq!(rev.gear, -1);
        assert_eq!(rev.gear_label(), "R");
    }

    #[test]
    fn parses_pcars2_shared_memory() {
        let mut buf = vec![0u8; 6900];
        put_u32(&mut buf, 0, 9);
        put_u32(&mut buf, 8, 2); // playing
        put_f32(&mut buf, 6848, 40.0); // 144 km/h
        put_f32(&mut buf, 6852, 6800.0);
        put_f32(&mut buf, 6856, 7800.0);
        put_f32(&mut buf, 6864, 1.0);
        put_f32(&mut buf, 6868, 0.0);
        put_i32(&mut buf, 6876, 4);

        let frame = parse_pcars2_shm(&buf).unwrap();
        assert_eq!(frame.game, SimGame::ProjectCars);
        assert_eq!(frame.rpm, 6800);
        assert_eq!(frame.redline, 7800);
        assert_eq!(frame.speed_kmh, 144);
        assert_eq!(frame.throttle_pct, 100);
        assert_eq!(frame.clutch_pct, 0);
        assert_eq!(frame.gear, 4);
    }

    #[test]
    fn parses_scs_ets2_shared_memory() {
        let mut buf = vec![0u8; 1024];
        buf[0] = 1; // sdkActive
        put_i32(&mut buf, 504, 10);
        put_f32(&mut buf, 740, 2200.0);
        put_f32(&mut buf, 948, 22.22); // ~80 km/h
        put_f32(&mut buf, 952, 1350.0);
        put_f32(&mut buf, 960, 0.40);
        put_f32(&mut buf, 968, 0.0);

        let frame = parse_scs_shm(&buf).unwrap();
        assert_eq!(frame.game, SimGame::Ets2);
        assert_eq!(frame.rpm, 1350);
        assert_eq!(frame.redline, 2200);
        assert_eq!(frame.speed_kmh, 80);
        assert_eq!(frame.throttle_pct, 40);
        assert_eq!(frame.gear, 10);
    }

    #[test]
    fn parses_flatshift_hello_and_cfg() {
        let h = parse_flatshift_hello(
            r#"{"t":"hello","fw":"FlatShift","ver":"0.11.0-beta.4","board":"ESP32-S3","name":"Shifter","ffb_cap":1,"ffb":1}"#,
        )
        .unwrap();
        assert_eq!(h.name, "Shifter");
        assert_eq!(h.board, "ESP32-S3");
        assert!(h.ffb_capable);
        assert!(h.ffb_enabled);

        let cfg = parse_flatshift_cfg(r#"{"t":"cfg","ffb_en":1,"ffb_prof":2,"ffb_gain":85,"ffb_max":38,"ffb_seq":1}"#)
            .unwrap();
        assert!(cfg.enabled);
        assert_eq!(cfg.profile, 2);
        assert_eq!(cfg.gain, 85);
        assert_eq!(cfg.max_pwm, 38);
        assert!(cfg.sequential);
    }
}
