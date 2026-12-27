//! The running bridge. Five small threads, so that nothing slow is ever in the way of something
//! that is felt in the wheel:
//!
//! * **inputs** reads the real devices the moment one of them changes and updates the virtual wheel,
//! * **feedback** takes the game's force feedback as soon as it arrives,
//! * **force** passes it on to the real wheel, always the newest values only,
//! * **watcher** finds devices that were plugged in, and opens them again after a reconnect,
//! * a short-lived **worker** starts and stops the bridge, because creating a USB device takes a
//!   second and must not freeze the window.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::*};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crate::core::config::{Config, Device, WheelSettings};
use crate::core::devices::{Found, pair};
use crate::core::forces::{Event, Forces};
use crate::core::mapping::{Plan, Reading, WheelState};
use crate::core::mixer::Scaled;
use crate::core::pid::Motion;
use crate::core::wheel::{REPORT_LEN, report};
use crate::rt::{self, Signal, Timer, now};

/// More real devices than this are ignored.
pub const MAX_DEVICES: usize = 16;

/// A device may miss reads for this long before its pedals and buttons are released.
const HOLD: f64 = 0.25;
const LOST_AFTER: f64 = 0.4;
/// The loop never waits longer than this while a game may be playing, even if nothing moves.
const LONGEST_PAUSE: f64 = 0.002;
const PREVIEW_PAUSE: f64 = 1.0 / 120.0;
const HIDDEN_PAUSE: f64 = 0.25;
const STALLED_AFTER: f64 = 0.25;
const LOOK_AT_GAME: f64 = 0.5;

/// What the engine needs from the system.
pub trait Backend: Send + Sync + 'static {
    /// Every controller that is plugged in, except our own virtual wheel.
    fn scan(&self) -> Vec<Found>;
    /// Opens a device for reading. `changed` is set whenever it has something new.
    fn open_input(&self, guid: &str, changed: &Arc<Signal>) -> Option<Box<dyn Input>>;
    /// Opens the real wheel for force feedback.
    fn open_wheel(&self, guid: &str) -> Result<Box<dyn Wheel>, String>;
    /// Makes the virtual wheel appear. Dropping it makes it disappear.
    fn create_wheel(&self, settings: &WheelSettings, log: &dyn Fn(String)) -> Result<Arc<dyn VirtualWheel>, String>;
    /// Lets no other program open these devices any more. Replaces what was hidden before.
    fn hide(&self, devices: &[Device]) -> Result<(), String>;
    /// A program that had a device open before it was hidden still has it. This takes it away.
    /// `false` if nobody had it.
    fn take_back(&self, device: &Device) -> Result<bool, String>;
    /// Shows everything again. Also cleans up after a crash.
    fn unhide(&self) -> Result<(), String>;
    /// Whether the game is still running and answers. While it is `sending` force it surely is, and
    /// that is the time to remember which program it is.
    fn is_game_alive(&self, sending: bool) -> bool;
}

pub trait Input: Send {
    fn read(&mut self) -> Option<Reading>;
}

pub trait Wheel: Send {
    fn apply(&mut self, slot: u8, effect: &Scaled) -> Result<(), String>;
    fn remove(&mut self, slot: u8);
    /// One steady force, -1..+1 of what the wheel can do.
    fn constant(&mut self, force: f64) -> Result<(), String>;
    fn stop_all(&mut self);
    fn is_alive(&mut self) -> bool;
}

pub trait VirtualWheel: Send + Sync {
    fn submit(&self, report: &[u8; REPORT_LEN]);
    /// Waits for force feedback from the game and passes on everything that arrived.
    fn receive(&self, seconds: f64, take: &mut dyn FnMut(u8, &[u8]));
    /// Tells the game what the wheel is doing.
    fn publish(&self, state: Playing);
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Playing {
    pub effect: u8,
    pub motors_on: bool,
    pub paused: bool,
    pub playing: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Status {
    #[default]
    Idle,
    Starting(Step),
    Running,
    Stopping,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Step {
    Hiding,
    Creating,
    Connecting,
}

/// Something that happened, for the window to show.
#[derive(Clone, Debug, PartialEq)]
pub enum Notice {
    Log(String),
    /// What is plugged in. Comes after the first look, and whenever it changes.
    Devices(Vec<Found>),
    Connected(String),
    Disconnected(String),
    Started,
    Ended,
    StartFailed(String),
    /// The bridge runs, but games can still see the real devices.
    NotHidden(String),
    Calmed,
    Stopped(String),
}

/// A copy of what is going on right now, for drawing.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Live {
    pub status: Status,
    pub output: WheelState,
    /// In the order of the enabled devices in the settings.
    pub inputs: [Option<Reading>; MAX_DEVICES],
    /// Force on the wheel, -1..+1 of what it can do.
    pub force: f64,
    pub force_ready: bool,
    pub effects: usize,
    pub reports_per_second: u32,
    pub passes_per_second: u32,
    /// Why the force is off, after an emergency stop.
    pub stopped: Option<String>,
}

struct Setup {
    config: Config,
    /// The enabled devices. A device's place in here is its slot.
    devices: Vec<Device>,
    plan: Plan,
}

impl Setup {
    fn new(config: Config) -> Self {
        let devices: Vec<Device> = config.devices.iter().filter(|d| d.enabled).take(MAX_DEVICES).cloned().collect();
        let ids: Vec<&str> = devices.iter().map(|d| d.stable_id.as_str()).collect();
        Self { plan: Plan::compile(&config.mappings, &ids), devices, config }
    }

    fn slot(&self, id: &str) -> Option<usize> {
        self.devices.iter().position(|d| d.stable_id == id)
    }
}

/// Everything about force, behind one lock.
struct Desk {
    forces: Forces,
    /// A wheel to take over, or `None` to let go of the current one.
    handover: Option<Option<Box<dyn Wheel>>>,
}

struct Bridge {
    wheel: Arc<dyn VirtualWheel>,
    stop: Arc<AtomicBool>,
    feedback: JoinHandle<()>,
}

struct Shared {
    backend: Arc<dyn Backend>,
    setup: Mutex<Arc<Setup>>,
    setup_version: AtomicU64,
    /// Devices the watcher opened, on their way to the input thread.
    arrivals: Mutex<Vec<(String, Box<dyn Input>)>>,
    open: Mutex<Vec<String>>,
    output: Mutex<Option<Arc<dyn VirtualWheel>>>,
    desk: Mutex<Desk>,
    desk_changed: Condvar,
    wheel_open: AtomicBool,
    want_force: AtomicBool,
    /// Held while the wheel is being opened, so nobody else tries. Why it failed the last time.
    connecting: Mutex<String>,
    inputs_changed: Arc<Signal>,
    scan_wanted: Signal,
    /// While set, no device may be open here, so it is clear who else is using one.
    hands_off: AtomicBool,
    hands_are_off: Signal,
    /// The devices that are hidden from games right now, by path.
    hidden: Mutex<Option<Vec<String>>>,
    live: Mutex<Live>,
    seen: AtomicBool,
    watched: AtomicBool,
    heartbeat: AtomicU64,
    notices: Mutex<VecDeque<Notice>>,
    wake_window: Box<dyn Fn() + Send + Sync>,
    bridge: Mutex<Option<Bridge>>,
    quit: AtomicBool,
}

pub struct Engine {
    shared: Arc<Shared>,
    threads: Vec<JoinHandle<()>>,
}

impl Engine {
    /// `wake_window` is called from other threads whenever there is a new [`Notice`].
    pub fn new(backend: Arc<dyn Backend>, config: Config, wake_window: impl Fn() + Send + Sync + 'static) -> Self {
        rt::keep_timers_precise();
        let forces = Forces::new(config.force_feedback.clone(), now());
        let shared = Arc::new(Shared {
            backend,
            setup: Mutex::new(Arc::new(Setup::new(config))),
            setup_version: AtomicU64::new(1),
            arrivals: Mutex::default(),
            open: Mutex::default(),
            output: Mutex::default(),
            desk: Mutex::new(Desk { forces, handover: None }),
            desk_changed: Condvar::new(),
            wheel_open: AtomicBool::new(false),
            want_force: AtomicBool::new(false),
            connecting: Mutex::default(),
            inputs_changed: Arc::default(),
            scan_wanted: Signal::default(),
            hands_off: AtomicBool::new(false),
            hands_are_off: Signal::default(),
            hidden: Mutex::default(),
            live: Mutex::default(),
            seen: AtomicBool::new(true),
            watched: AtomicBool::new(true),
            heartbeat: AtomicU64::new(now().to_bits()),
            notices: Mutex::default(),
            wake_window: Box::new(wake_window),
            bridge: Mutex::default(),
            quit: AtomicBool::new(false),
        });
        let spawn = |name: &str, run: fn(&Shared)| {
            let shared = shared.clone();
            thread::Builder::new().name(name.into()).spawn(move || run(&shared)).expect("Windows can start a thread")
        };
        let threads = vec![spawn("inputs", input_loop), spawn("force", force_loop), spawn("watcher", watch_loop)];
        shared.scan_wanted.set();
        Self { shared, threads }
    }

    /// Takes over changed settings. Safe at any time, also while a game is running.
    pub fn configure(&self, config: Config) {
        let force = config.force_feedback.clone();
        *lock(&self.shared.setup) = Arc::new(Setup::new(config));
        self.shared.setup_version.fetch_add(1, Release);
        self.shared.with_forces(|f| f.configure(force, now()));
        self.shared.inputs_changed.set();
        self.shared.scan_wanted.set();
    }

    pub fn live(&self) -> Live {
        self.shared.seen.store(true, Release);
        lock(&self.shared.live).clone()
    }

    pub fn status(&self) -> Status {
        lock(&self.shared.live).status
    }

    /// Whether anyone is looking. A minimised window does not need 120 previews a second.
    pub fn set_watched(&self, watched: bool) {
        self.shared.watched.store(watched, Release);
        self.shared.inputs_changed.set();
    }

    pub fn notices(&self) -> Vec<Notice> {
        lock(&self.shared.notices).drain(..).collect()
    }

    pub fn request_scan(&self) {
        self.shared.scan_wanted.set();
    }

    pub fn start(&self) {
        if !self.shared.change_status(|s| (s == Status::Idle).then_some(Status::Starting(Step::Hiding))) {
            return;
        }
        let shared = self.shared.clone();
        thread::spawn(move || {
            if let Err(problem) = start(&shared) {
                shut_down_bridge(&shared);
                shared.change_status(|_| Some(Status::Idle));
                shared.tell(Notice::StartFailed(problem));
            }
        });
    }

    pub fn stop(&self) {
        if self.shared.change_status(|s| (s == Status::Running).then_some(Status::Stopping)) {
            let shared = self.shared.clone();
            thread::spawn(move || {
                shut_down_bridge(&shared);
                shared.change_status(|_| Some(Status::Idle));
                shared.tell(Notice::Ended);
            });
        }
    }

    pub fn emergency_stop(&self, reason: &str) {
        self.shared.emergency_stop(reason);
    }

    pub fn resume(&self) {
        self.shared.with_forces(|f| f.resume(now()));
        lock(&self.shared.live).stopped = None;
        self.shared.log("Force is on again and fades in.");
    }

    /// A short, gentle pull to check direction and strength, while no game is using the wheel.
    pub fn test_pull(&self, newton_metres: f64) {
        let shared = self.shared.clone();
        if self.status() == Status::Idle {
            thread::spawn(move || {
                if let Err(problem) = test_pull(&shared, newton_metres) {
                    shared.tell(Notice::Log(problem));
                }
            });
        }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        // A start or stop that is still under way finishes first, so nothing is left half done.
        for _ in 0..100 {
            if matches!(self.status(), Status::Idle | Status::Running) {
                break;
            }
            thread::sleep(Duration::from_millis(100));
        }
        shut_down_bridge(&self.shared);
        self.shared.quit.store(true, Release);
        self.shared.inputs_changed.set();
        self.shared.scan_wanted.set();
        self.shared.desk_changed.notify_all();
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}

/// A panic elsewhere must not take the emergency stop down with it.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl Shared {
    fn tell(&self, notice: Notice) {
        lock(&self.notices).push_back(notice);
        (self.wake_window)();
    }

    fn log(&self, text: impl Into<String>) {
        self.tell(Notice::Log(text.into()));
    }

    fn quitting(&self) -> bool {
        self.quit.load(Acquire)
    }

    fn setup(&self) -> Arc<Setup> {
        lock(&self.setup).clone()
    }

    fn change_status(&self, next: impl FnOnce(Status) -> Option<Status>) -> bool {
        let mut live = lock(&self.live);
        let Some(status) = next(live.status) else { return false };
        live.status = status;
        drop(live);
        (self.wake_window)();
        true
    }

    fn with_forces<T>(&self, change: impl FnOnce(&mut Forces) -> T) -> T {
        let mut desk = lock(&self.desk);
        let result = change(&mut desk.forces);
        let work = desk.forces.has_work();
        drop(desk);
        if work {
            self.desk_changed.notify_one();
        }
        result
    }

    fn hand_over(&self, wheel: Option<Box<dyn Wheel>>) {
        lock(&self.desk).handover = Some(wheel);
        self.desk_changed.notify_one();
    }

    fn emergency_stop(&self, reason: &str) {
        self.with_forces(Forces::stop);
        lock(&self.live).stopped = Some(reason.into());
        self.tell(Notice::Stopped(reason.into()));
    }

    fn is_open(&self, id: &str) -> bool {
        lock(&self.open).iter().any(|open| open == id)
    }

    fn is_starting(&self) -> bool {
        matches!(lock(&self.live).status, Status::Starting(_))
    }
}

// ------------------------------------------------------------------ Starting and stopping

fn start(shared: &Arc<Shared>) -> Result<(), String> {
    let setup = shared.setup();
    let log = |text: String| shared.log(text);

    let open = lock(&shared.open).clone();
    if setup.config.hid_hide.enabled {
        shared.hands_off.store(true, Release);
        shared.inputs_changed.set();
        shared.hands_are_off.wait(1.0);
        let devices: Vec<Device> = setup.devices.iter().filter(|d| d.hide_with_hid_hide).cloned().collect();
        hide(shared, &devices);
        shared.hands_off.store(false, Release);
        shared.scan_wanted.set();
    }

    shared.change_status(|_| Some(Status::Starting(Step::Creating)));
    let wheel = shared.backend.create_wheel(&setup.config.virtual_wheel, &log)?;
    wheel.submit(&report(&WheelState::default()));
    wheel.publish(Playing { motors_on: true, ..Default::default() });

    shared.change_status(|_| Some(Status::Starting(Step::Connecting)));
    {
        let mut desk = lock(&shared.desk);
        desk.forces = Forces::new(setup.config.force_feedback.clone(), now());
    }
    lock(&shared.live).stopped = None;
    let stop = Arc::new(AtomicBool::new(false));
    let feedback = {
        let (shared, wheel, stop) = (shared.clone(), wheel.clone(), stop.clone());
        thread::Builder::new()
            .name("feedback".into())
            .spawn(move || feedback_loop(&shared, &*wheel, &stop))
            .map_err(|e| e.to_string())?
    };
    *lock(&shared.output) = Some(wheel.clone());
    *lock(&shared.bridge) = Some(Bridge { wheel, stop, feedback });

    // Hiding takes the devices away for a moment, and a game should not have to do without them.
    let end = now() + 3.0;
    while !open.iter().all(|id| shared.is_open(id)) && now() < end {
        thread::sleep(Duration::from_millis(5));
    }
    if setup.config.force_feedback.enabled {
        shared.want_force.store(true, Release);
        if !connect_force(shared, &setup) {
            shared.log("Force feedback starts by itself when your wheel is connected.");
        }
    }
    shared.heartbeat.store(now().to_bits(), Release);
    shared.inputs_changed.set();
    shared.change_status(|_| Some(Status::Running));
    shared.tell(Notice::Started);
    Ok(())
}

/// Makes sure that games can only see the virtual wheel.
fn hide(shared: &Shared, devices: &[Device]) {
    let paths: Vec<String> = devices.iter().filter_map(|d| d.instance_path.clone()).collect();
    if paths.is_empty() {
        return;
    }
    if let Err(problem) = shared.backend.hide(devices) {
        shared.tell(Notice::NotHidden(problem));
        return;
    }
    let before = lock(&shared.hidden).replace(paths).unwrap_or_default();
    let mut stuck = Vec::new();
    for device in devices.iter().filter(|d| d.instance_path.as_ref().is_some_and(|p| !before.contains(p))) {
        match shared.backend.take_back(device) {
            Ok(false) => shared.log(format!("{} is hidden from games.", device.name)),
            Ok(true) => shared.log(format!("{} is hidden from games, and nobody has it open any more.", device.name)),
            Err(problem) => {
                shared.log(format!("{}: {problem}", device.name));
                stuck.push(device.name.as_str());
            }
        }
    }
    if !stuck.is_empty() {
        shared.tell(Notice::NotHidden(format!(
            "{} is still open in another program, so games may see it too. Unplug it and plug it back in.",
            stuck.join(" and ")
        )));
    }
}

fn unhide(shared: &Shared) {
    if lock(&shared.hidden).take().is_some()
        && let Err(problem) = shared.backend.unhide()
    {
        shared.log(format!("Your devices are still hidden. {problem}"));
    }
}

fn shut_down_bridge(shared: &Shared) {
    {
        // Whoever is opening the wheel right now finishes first, so that it is closed here for sure.
        let _connecting = lock(&shared.connecting);
        shared.want_force.store(false, Release);
    }
    shared.with_forces(Forces::stop);
    shared.hand_over(None);
    *lock(&shared.output) = None;
    let bridge = lock(&shared.bridge).take();
    if let Some(Bridge { wheel, stop, feedback }) = bridge {
        // Leave the game with released pedals, not with whatever was pressed last.
        wheel.submit(&report(&WheelState::default()));
        stop.store(true, Release);
        let _ = feedback.join();
        // The input thread may still be using it for one more pass. Taking the device away is slow
        // and belongs here.
        while Arc::strong_count(&wheel) > 1 {
            thread::sleep(Duration::from_millis(1));
        }
        drop(wheel);
    }
    unhide(shared);
    let mut live = lock(&shared.live);
    (live.force, live.effects, live.stopped) = (0.0, 0, None);
}

fn test_pull(shared: &Shared, newton_metres: f64) -> Result<(), String> {
    const GENTLE: f64 = 1.5;
    let setup = shared.setup();
    let force = &setup.config.force_feedback;
    let target = setup.config.force_target().ok_or("Choose your wheel on the Devices page first.")?;
    let guid = target.last_instance_guid.as_deref().ok_or("Your wheel is not connected.")?;
    let mut wheel = shared.backend.open_wheel(guid)?;

    let strength = newton_metres.abs().min(GENTLE).min(force.max_nm()) / force.physical_wheel_peak_nm.max(1.0);
    let direction = newton_metres.signum() * if force.invert_direction { -1.0 } else { 1.0 };
    let result = (0..=60).try_for_each(|i| {
        let ramp = f64::from(i.min(60 - i)) / 15.0;
        let sent = wheel.constant(strength * direction * ramp.min(1.0));
        thread::sleep(Duration::from_millis(10));
        sent
    });
    wheel.stop_all();
    result
}

// ------------------------------------------------------------------ Reading inputs

struct Slot {
    id: String,
    name: String,
    input: Option<Box<dyn Input>>,
    last: Option<Reading>,
    seen: f64,
}

fn input_loop(shared: &Shared) {
    rt::raise_thread_priority();
    let (mut timer, idle) = (Timer::default(), Signal::default());
    let mut setup = shared.setup();
    let mut version = 0;
    let mut slots: Vec<Slot> = Vec::new();
    let mut output = WheelState::default();
    let mut motion = Tracker::default();
    let mut sent = [0; REPORT_LEN];
    let mut sent_at = 0.0;
    let mut meter = Meter::default();
    let mut pressed = [0u128; MAX_DEVICES];

    while !shared.quitting() {
        let time = now();
        shared.heartbeat.store(time.to_bits(), Release);

        let newest = shared.setup_version.load(Acquire);
        if newest != version {
            version = newest;
            setup = shared.setup();
            slots = rearrange(slots, &setup.devices);
            pressed = [0; MAX_DEVICES];
        }
        if shared.hands_off.load(Acquire) {
            slots.iter_mut().for_each(|slot| slot.input = None);
            lock(&shared.arrivals).clear();
            lock(&shared.open).clear();
            shared.hands_are_off.set();
        }
        for (id, input) in lock(&shared.arrivals).drain(..) {
            if let Some(slot) = slots.iter_mut().find(|s| s.id == id) {
                slot.input = Some(input);
                slot.seen = time;
            }
        }

        let mut readings = [None; MAX_DEVICES];
        for (slot, reading) in slots.iter_mut().zip(&mut readings) {
            slot.read(shared, time);
            *reading = slot.last.filter(|_| time - slot.seen <= HOLD);
        }

        output = setup.plan.build(&readings, setup.config.virtual_wheel.steering_ratio(), &output);
        let wheel = lock(&shared.output).clone();
        let running = wheel.is_some();
        if let Some(wheel) = wheel {
            let bytes = report(&output);
            if bytes != sent || time - sent_at > 0.25 {
                wheel.submit(&bytes);
                (sent, sent_at) = (bytes, time);
            }
            let motion = motion.follow(output.steering, time);
            match shared.with_forces(|f| f.tick(time, motion)) {
                Some(Event::Calmed) => shared.tell(Notice::Calmed),
                Some(Event::Stopped) => shared.emergency_stop("The wheel was shaking hard and kept doing it."),
                None => {}
            }
        } else {
            motion = Tracker::default();
        }

        meter.pass();
        show(shared, &mut meter, &mut pressed, readings, output, time);

        let pause = if running {
            LONGEST_PAUSE
        } else if shared.watched.load(Acquire) {
            PREVIEW_PAUSE
        } else {
            HIDDEN_PAUSE
        };
        let shortest = if running { 1.0 / f64::from(setup.config.runtime.polling_hz) } else { PREVIEW_PAUSE };
        if timer.wait(&shared.inputs_changed, pause) {
            // Something moved. A device that reports more often than the chosen rate has to wait.
            let early = time + shortest - now();
            if early > 0.0 {
                timer.wait(&idle, early);
            }
        }
    }
}

fn rearrange(old: Vec<Slot>, devices: &[Device]) -> Vec<Slot> {
    let mut old = old;
    devices
        .iter()
        .map(|d| match old.iter().position(|s| s.id == d.stable_id) {
            Some(i) => Slot { name: d.name.clone(), ..old.swap_remove(i) },
            None => Slot { id: d.stable_id.clone(), name: d.name.clone(), input: None, last: None, seen: 0.0 },
        })
        .collect()
}

impl Slot {
    fn read(&mut self, shared: &Shared, time: f64) {
        let Some(input) = &mut self.input else { return };
        if let Some(reading) = input.read() {
            (self.last, self.seen) = (Some(reading), time);
        } else if time - self.seen > LOST_AFTER {
            self.input = None;
            lock(&shared.open).retain(|id| *id != self.id);
            shared.tell(Notice::Disconnected(self.name.clone()));
            shared.scan_wanted.set();
        }
    }
}

/// Hands the newest state to the window. A button press can be far shorter than one picture, so
/// presses are held until the window has seen them.
fn show(
    shared: &Shared,
    meter: &mut Meter,
    pressed: &mut [u128; MAX_DEVICES],
    mut readings: [Option<Reading>; MAX_DEVICES],
    output: WheelState,
    time: f64,
) {
    if shared.seen.swap(false, AcqRel) {
        *pressed = [0; MAX_DEVICES];
    }
    for (reading, held) in readings.iter_mut().zip(pressed) {
        if let Some(reading) = reading {
            *held |= reading.buttons;
            reading.buttons = *held;
        }
    }
    let (force, effects, reports) = {
        let desk = lock(&shared.desk);
        (desk.forces.shown(), desk.forces.decoder().running(), desk.forces.reports())
    };
    let mut live = lock(&shared.live);
    live.output = output;
    live.inputs = readings;
    (live.force, live.effects) = (force, effects);
    live.force_ready = shared.wheel_open.load(Acquire);
    if let Some((passes, reports)) = meter.read(reports, time) {
        (live.passes_per_second, live.reports_per_second) = (passes, reports);
    }
}

#[derive(Default)]
struct Meter {
    passes: u32,
    reports: u64,
    since: f64,
}

impl Meter {
    fn pass(&mut self) {
        self.passes += 1;
    }

    fn read(&mut self, reports: u64, time: f64) -> Option<(u32, u32)> {
        let span = time - self.since;
        if span < 0.5 {
            return None;
        }
        // The count starts again with every start of the bridge.
        let arrived = reports.saturating_sub(self.reports);
        let result = (f64::from(self.passes) / span, arrived as f64 / span);
        (self.passes, self.reports, self.since) = (0, reports, time);
        Some((result.0.round() as u32, result.1.round() as u32))
    }
}

/// Works out how fast the wheel turns. Smoothed over 15 ms, otherwise a single step of the sensor
/// looks like a huge acceleration.
#[derive(Default)]
struct Tracker {
    at: Option<f64>,
    motion: Motion,
}

impl Tracker {
    fn follow(&mut self, position: f64, time: f64) -> Motion {
        if let Some(at) = self.at {
            let dt = (time - at).max(0.0002);
            let blend = dt / (dt + 0.015);
            let before = self.motion;
            self.motion.velocity += ((position - before.position) / dt - before.velocity) * blend;
            self.motion.acceleration += ((self.motion.velocity - before.velocity) / dt - before.acceleration) * blend;
        }
        self.at = Some(time);
        self.motion.position = position;
        self.motion
    }
}

// ------------------------------------------------------------------ Force feedback

fn feedback_loop(shared: &Shared, wheel: &dyn VirtualWheel, stop: &AtomicBool) {
    rt::raise_thread_priority();
    let mut told = Playing::default();
    while !stop.load(Acquire) {
        let mut state = told;
        wheel.receive(0.1, &mut |id, data| {
            state = shared.with_forces(|f| {
                f.report(id, data, now());
                let d = f.decoder();
                Playing { effect: d.active(), motors_on: d.motors_on(), paused: d.paused(), playing: d.running() > 0 }
            });
        });
        if state != told {
            wheel.publish(state);
            told = state;
        }
    }
}

fn force_loop(shared: &Shared) {
    rt::raise_thread_priority();
    let mut wheel: Option<Box<dyn Wheel>> = None;
    let mut complaint = String::new();
    let mut stalled = 0;
    let (mut checked, mut looked) = (0.0, 0.0);
    while !shared.quitting() {
        let (batch, handover) = {
            let desk = lock(&shared.desk);
            let waiting = |d: &mut Desk| !d.forces.has_work() && d.handover.is_none() && !shared.quitting();
            let (mut desk, _) = shared
                .desk_changed
                .wait_timeout_while(desk, Duration::from_millis(100), waiting)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let handover = desk.handover.take();
            if let Some(new) = &handover {
                desk.forces.set_wheel_ready(new.is_some(), now());
            }
            (desk.forces.take(), handover)
        };

        if let Some(new) = handover {
            if let Some(mut old) = wheel.take() {
                old.stop_all();
            }
            wheel = new;
            shared.wheel_open.store(wheel.is_some(), Release);
        }

        // Two looks in a row, so waking the PC from sleep is not mistaken for a hang.
        let silent = now() - f64::from_bits(shared.heartbeat.load(Acquire)) > STALLED_AFTER;
        stalled = if silent && wheel.is_some() { stalled + 1 } else { 0 };
        if stalled == 2 {
            shared.emergency_stop("The bridge stopped reading your wheel.");
        }

        let Some(open) = &mut wheel else { continue };
        let result = send(&mut **open, batch);
        if now() - looked > LOOK_AT_GAME {
            looked = now();
            let sending = lock(&shared.desk).forces.quiet(looked) < LOOK_AT_GAME;
            if shared.backend.is_game_alive(sending) && !sending {
                lock(&shared.desk).forces.still_there(looked);
            }
        }
        // An unplugged wheel is only noticed when it is used, so it is asked now and then.
        if result.is_err() || now() - checked > 1.0 {
            checked = now();
            if !open.is_alive() {
                wheel = None;
                shared.wheel_open.store(false, Release);
                shared.with_forces(|f| f.set_wheel_ready(false, now()));
                shared.log(format!(
                    "Lost the wheel. Force feedback returns by itself when it is back. {}",
                    result.err().unwrap_or_default()
                ));
                shared.scan_wanted.set();
                continue;
            }
        }
        if let Err(problem) = result
            && problem != complaint
        {
            shared.log(problem.clone());
            complaint = problem;
        }
    }
    if let Some(mut wheel) = wheel {
        wheel.stop_all();
    }
}

fn send(wheel: &mut dyn Wheel, batch: crate::core::forces::Batch) -> Result<(), String> {
    if batch.stop_all {
        wheel.stop_all();
    }
    for slot in batch.removed {
        wheel.remove(slot);
    }
    let mut result = Ok(());
    for (slot, effect) in &batch.effects {
        result = result.and(wheel.apply(*slot, effect));
    }
    if let Some(force) = batch.constant {
        result = result.and(wheel.constant(force));
    }
    result
}

/// Opens the real wheel if it should be open and is not.
fn connect_force(shared: &Shared, setup: &Setup) -> bool {
    let mut last_problem = lock(&shared.connecting);
    if !shared.want_force.load(Acquire) || shared.wheel_open.load(Acquire) {
        return shared.wheel_open.load(Acquire);
    }
    let Some(target) = setup.config.force_target() else { return false };
    let Some(guid) = &target.last_instance_guid else { return false };
    match shared.backend.open_wheel(guid) {
        Ok(wheel) => {
            // Set here already, so it is not opened a second time before the other thread takes it.
            shared.wheel_open.store(true, Release);
            last_problem.clear();
            shared.hand_over(Some(wheel));
            shared.log(format!("Force feedback goes to {}.", target.name));
            true
        }
        Err(problem) => {
            // It is tried again and again, but that is not worth a line each time.
            if shared.is_open(&target.stable_id) && *last_problem != problem {
                last_problem.clone_from(&problem);
                shared.log(problem);
            }
            false
        }
    }
}

// ------------------------------------------------------------------ Finding devices

fn watch_loop(shared: &Shared) {
    const AT_ONCE: f64 = 0.03;
    const SOON: f64 = 1.5;
    const EVERYTHING: f64 = 10.0;
    const QUIET: f64 = 60.0;
    let mut known: Vec<Found> = Vec::new();
    let mut scanned = f64::NEG_INFINITY;
    let mut asked = false;
    if let Err(problem) = shared.backend.unhide() {
        shared.log(format!("Your devices are still hidden from the last time. {problem}"));
    }
    loop {
        let setup = shared.setup();
        let missing = setup.devices.iter().any(|d| !shared.is_open(&d.stable_id))
            || (shared.want_force.load(Acquire) && !shared.wheel_open.load(Acquire));
        asked |= shared.scan_wanted.wait(match () {
            _ if shared.is_starting() || asked => AT_ONCE,
            _ if missing => SOON,
            _ => QUIET,
        });
        if shared.quitting() {
            return;
        }
        // Hiding takes known devices away for a moment. Looking for others can wait until after that.
        let starting = shared.is_starting();
        if asked && !starting && scanned.is_finite() {
            // Windows announces a device a moment before it can be opened.
            thread::sleep(Duration::from_millis(200));
        }

        let setup = shared.setup();
        // A full scan takes a while, so between scans only the known missing ones are tried.
        let everything = !starting && (asked || now() - scanned > EVERYTHING);
        if everything {
            asked = false;
            let first = !scanned.is_finite();
            let found = shared.backend.scan();
            scanned = now();
            if first || found != known {
                known.clone_from(&found);
                shared.tell(Notice::Devices(found));
            }
        }

        let pairs = pair(&setup.devices, &known);
        if lock(&shared.hidden).is_some() {
            // In another USB port a device has another path, and that one is not hidden yet.
            let devices = setup.devices.iter().zip(&pairs).filter(|(device, _)| device.hide_with_hid_hide);
            let devices: Vec<Device> = devices
                .map(|(device, place)| {
                    let path = place.and_then(|i| known[i].path.clone());
                    Device { instance_path: path.or(device.instance_path.clone()), ..device.clone() }
                })
                .collect();
            let is_hidden = |path: &String| lock(&shared.hidden).as_ref().is_none_or(|paths| paths.contains(path));
            if !devices.iter().filter_map(|d| d.instance_path.as_ref()).all(is_hidden) {
                hide(shared, &devices);
            }
        }
        if shared.hands_off.load(Acquire) {
            continue;
        }
        for (device, place) in setup.devices.iter().zip(pairs) {
            let guid = match place {
                Some(i) => Some(&known[i].guid),
                None if !everything => device.last_instance_guid.as_ref(),
                None => None,
            };
            let Some(guid) = guid.filter(|_| !shared.is_open(&device.stable_id)) else { continue };
            // The settings may have changed meanwhile. A device nobody wants any more is dropped.
            if let Some(input) = shared.backend.open_input(guid, &shared.inputs_changed)
                && shared.setup().slot(&device.stable_id).is_some()
            {
                lock(&shared.open).push(device.stable_id.clone());
                lock(&shared.arrivals).push((device.stable_id.clone(), input));
                shared.inputs_changed.set();
                if !starting {
                    shared.tell(Notice::Connected(device.name.clone()));
                }
            }
        }
        lock(&shared.open).retain(|id| shared.setup().slot(id).is_some());
        connect_force(shared, &shared.setup());
    }
}

#[cfg(test)]
#[path = "engine_tests.rs"]
mod tests;
