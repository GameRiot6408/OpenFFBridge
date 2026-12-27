use std::sync::atomic::AtomicUsize;

use super::*;
use crate::core::assign::{Source, rule_for};
use crate::core::mapping::{Control, InputKind};
use crate::core::pid::tests::{constant, set_effect};
use crate::core::pid::{Kind, OPERATION, SET_CONSTANT, SET_EFFECT};

/// A pretend PC: devices can be unplugged, a game can send force, and everything is recorded.
#[derive(Default)]
struct Pc {
    plugged: Mutex<Vec<Found>>,
    reading: Mutex<Reading>,
    wheel_lost: AtomicBool,
    torque: Mutex<Vec<i32>>,
    stops: AtomicUsize,
    game: Mutex<Vec<(u8, Vec<u8>)>>,
    game_sent: Signal,
    report: Mutex<Option<[u8; REPORT_LEN]>>,
    created: AtomicUsize,
    removed: AtomicUsize,
    open: AtomicUsize,
    hidden: Mutex<Vec<String>>,
    /// Something like Steam that already has the wheel open.
    other_program: AtomicBool,
    broken_driver: AtomicBool,
    game_crashed: AtomicBool,
}

struct FakeBackend(Arc<Pc>);
struct FakeInput(Arc<Pc>, String);
struct FakeWheel(Arc<Pc>);
struct FakeVirtual(Arc<Pc>);

impl Backend for FakeBackend {
    fn scan(&self) -> Vec<Found> {
        lock(&self.0.plugged).clone()
    }

    fn open_input(&self, guid: &str, _changed: &Arc<Signal>) -> Option<Box<dyn Input>> {
        let there = lock(&self.0.plugged).iter().any(|f| f.guid == guid);
        there.then(|| Box::new(FakeInput::new(self.0.clone(), guid)) as Box<dyn Input>)
    }

    fn open_wheel(&self, _guid: &str) -> Result<Box<dyn Wheel>, String> {
        if self.0.wheel_lost.load(Acquire) { Err("gone".into()) } else { Ok(Box::new(FakeWheel(self.0.clone()))) }
    }

    fn create_wheel(&self, _: &WheelSettings, _: &dyn Fn(String)) -> Result<Arc<dyn VirtualWheel>, String> {
        if self.0.broken_driver.load(Acquire) {
            return Err("The driver is missing.".into());
        }
        self.0.created.fetch_add(1, AcqRel);
        Ok(Arc::new(FakeVirtual(self.0.clone())))
    }

    fn hide(&self, devices: &[Device]) -> Result<(), String> {
        *lock(&self.0.hidden) = devices.iter().filter_map(|d| d.instance_path.clone()).collect();
        Ok(())
    }

    fn take_back(&self, _: &Device) -> Result<bool, String> {
        assert_eq!(self.0.open.load(Acquire), 0, "our own use of it must not look like somebody else's");
        Ok(self.0.other_program.swap(false, AcqRel))
    }

    fn unhide(&self) -> Result<(), String> {
        lock(&self.0.hidden).clear();
        Ok(())
    }

    fn is_game_alive(&self, sending: bool) -> bool {
        sending || !self.0.game_crashed.load(Acquire)
    }
}

impl FakeInput {
    fn new(pc: Arc<Pc>, guid: &str) -> Self {
        pc.open.fetch_add(1, AcqRel);
        Self(pc, guid.into())
    }
}

impl Drop for FakeInput {
    fn drop(&mut self) {
        self.0.open.fetch_sub(1, AcqRel);
    }
}

impl Input for FakeInput {
    fn read(&mut self) -> Option<Reading> {
        lock(&self.0.plugged).iter().any(|f| f.guid == self.1).then(|| *lock(&self.0.reading))
    }
}

impl Wheel for FakeWheel {
    fn apply(&mut self, _slot: u8, effect: &Scaled) -> Result<(), String> {
        if !self.is_alive() {
            return Err("gone".into());
        }
        lock(&self.0.torque).push(effect.magnitude);
        Ok(())
    }

    fn remove(&mut self, _slot: u8) {}

    fn constant(&mut self, force: f64) -> Result<(), String> {
        lock(&self.0.torque).push((force * 10_000.0) as i32);
        Ok(())
    }

    fn stop_all(&mut self) {
        self.0.stops.fetch_add(1, AcqRel);
    }

    fn is_alive(&mut self) -> bool {
        !self.0.wheel_lost.load(Acquire)
    }
}

impl VirtualWheel for FakeVirtual {
    fn submit(&self, report: &[u8; REPORT_LEN]) {
        *lock(&self.0.report) = Some(*report);
    }

    fn receive(&self, seconds: f64, take: &mut dyn FnMut(u8, &[u8])) {
        self.0.game_sent.wait(seconds);
        for (id, data) in lock(&self.0.game).drain(..) {
            take(id, &data);
        }
    }

    fn publish(&self, _: Playing) {}
}

impl Drop for FakeVirtual {
    fn drop(&mut self) {
        self.0.removed.fetch_add(1, AcqRel);
    }
}

impl Pc {
    fn game_sends(&self, reports: Vec<(u8, Vec<u8>)>) {
        lock(&self.game).extend(reports);
        self.game_sent.set();
    }
}

fn rig() -> (Arc<Pc>, Engine) {
    let found = Found {
        guid: "wheel".into(),
        name: "FFBoard".into(),
        path: Some("port 1".into()),
        vendor_id: 0x1209,
        product_id: 0xFFB0,
        force_feedback: true,
        ..Default::default()
    };
    let pc = Arc::new(Pc { plugged: Mutex::new(vec![found]), ..Default::default() });
    let mut config = Config::default();
    config.devices.push(Device {
        stable_id: "w".into(),
        name: "FFBoard".into(),
        instance_path: Some("port 1".into()),
        last_instance_guid: Some("wheel".into()),
        vendor_id: Some(0x1209),
        product_id: Some(0xFFB0),
        enabled: true,
        is_ffb_target: true,
        hide_with_hid_hide: true,
    });
    let source = Source { slot: 0, kind: InputKind::Axis, index: 0 };
    config.mappings.push(rule_for(source, "w", "FFBoard", Control::Steering, 0));
    config.force_feedback.physical_wheel_peak_nm = 10.0;
    config.force_feedback.hard_torque_limit_nm = 10.0;
    let engine = Engine::new(Arc::new(FakeBackend(pc.clone())), config, || {});
    (pc, engine)
}

/// Waits until something is true, for at most three seconds.
fn until(what: &str, check: impl Fn() -> bool) {
    let end = now() + 3.0;
    while !check() {
        assert!(now() < end, "{what} did not happen");
        thread::sleep(Duration::from_millis(2));
    }
}

fn running(pc: &Pc, engine: &Engine) {
    until("connecting", || engine.live().inputs[0].is_some());
    engine.start();
    until("starting", || engine.status() == Status::Running);
    assert_eq!(pc.open.load(Acquire), 1, "it is open again before a game can miss it");
    until("everything", || engine.live().force_ready && engine.live().inputs[0].is_some());
    assert_eq!(*lock(&pc.hidden), ["port 1"]);
}

#[test]
fn steering_reaches_the_game_and_force_reaches_the_wheel() {
    let (pc, engine) = rig();
    running(&pc, &engine);
    lock(&pc.reading).axes[0] = 0.5;
    until("steering", || lock(&pc.report).is_some_and(|r| i16::from_le_bytes([r[0], r[1]]) == 16_384));

    pc.game_sends(vec![
        (SET_EFFECT, set_effect(1, Kind::Constant, 0xFFFF, 255, 9000)),
        (SET_CONSTANT, constant(1, 8_000)),
        (OPERATION, vec![1, 1, 1]),
    ]);
    until("full force after the fade", || lock(&pc.torque).last() == Some(&8_000));
    let sent = lock(&pc.torque).clone();
    assert!(sent[0] < 4_000, "it starts gently, not at {}", sent[0]);
}

#[test]
fn nothing_plugged_in_is_news_too() {
    let engine = Engine::new(Arc::new(FakeBackend(Arc::default())), Config::default(), || {});
    until("the first look", || engine.notices().contains(&Notice::Devices(Vec::new())));
}

#[test]
fn a_crashed_game_lets_go_of_the_wheel() {
    let (pc, engine) = rig();
    running(&pc, &engine);
    pc.game_sends(vec![
        (SET_EFFECT, set_effect(1, Kind::Constant, 0xFFFF, 255, 9000)),
        (SET_CONSTANT, constant(1, 8_000)),
        (OPERATION, vec![1, 1, 1]),
    ]);
    until("full force", || lock(&pc.torque).last() == Some(&8_000));
    thread::sleep(Duration::from_millis(1_800));
    assert_eq!(lock(&pc.torque).last(), Some(&8_000), "it is quiet, but it is still there");
    pc.game_crashed.store(true, Release);
    until("letting go", || lock(&pc.torque).last() == Some(&0));
}

#[test]
fn an_unplugged_wheel_comes_back_by_itself() {
    let (pc, engine) = rig();
    running(&pc, &engine);
    let saved = lock(&pc.plugged).clone();
    pc.wheel_lost.store(true, Release);
    lock(&pc.plugged).clear();
    let told = Mutex::new(Vec::new());
    until("losing it", || {
        lock(&told).extend(engine.notices());
        lock(&told).contains(&Notice::Disconnected("FFBoard".into())) && !engine.live().force_ready
    });
    assert_eq!(engine.live().inputs[0], None);
    assert_eq!(engine.status(), Status::Running);

    *lock(&pc.plugged) = saved;
    pc.wheel_lost.store(false, Release);
    engine.request_scan();
    until("coming back", || engine.live().inputs[0].is_some() && engine.live().force_ready);
}

#[test]
fn an_emergency_stop_silences_the_wheel_until_it_is_resumed() {
    let (pc, engine) = rig();
    running(&pc, &engine);
    pc.game_sends(vec![
        (SET_EFFECT, set_effect(1, Kind::Constant, 0xFFFF, 255, 9000)),
        (SET_CONSTANT, constant(1, 5_000)),
        (OPERATION, vec![1, 1, 1]),
    ]);
    until("force", || lock(&pc.torque).last().is_some_and(|t| *t > 0));
    let stops = pc.stops.load(Acquire);
    engine.emergency_stop("test");
    until("the stop", || pc.stops.load(Acquire) > stops);
    let count = lock(&pc.torque).len();
    pc.game_sends(vec![(SET_CONSTANT, constant(1, 9_000))]);
    thread::sleep(Duration::from_millis(60));
    assert_eq!(lock(&pc.torque).len(), count, "nothing gets through");
    assert_eq!(engine.live().stopped.as_deref(), Some("test"));

    engine.resume();
    until("force again", || lock(&pc.torque).last() == Some(&9_000));
}

#[test]
fn stopping_puts_everything_back() {
    let (pc, engine) = rig();
    running(&pc, &engine);
    engine.stop();
    until("stopping", || engine.status() == Status::Idle);
    assert_eq!((pc.created.load(Acquire), pc.removed.load(Acquire)), (1, 1));
    assert!(lock(&pc.hidden).is_empty());
    engine.start();
    until("a second start", || engine.status() == Status::Running);
    drop(engine);
    assert_eq!((pc.created.load(Acquire), pc.removed.load(Acquire)), (2, 2));
}

#[test]
fn a_failed_start_says_why_and_leaves_nothing_behind() {
    let (pc, engine) = rig();
    pc.broken_driver.store(true, Release);
    engine.start();
    let told = Mutex::new(Vec::new());
    until("the message", || {
        lock(&told).extend(engine.notices());
        lock(&told).contains(&Notice::StartFailed("The driver is missing.".into()))
    });
    assert_eq!(engine.status(), Status::Idle);
    assert!(lock(&pc.hidden).is_empty(), "the devices are visible again");
}

#[test]
fn a_wheel_in_another_usb_port_is_hidden_too() {
    let (pc, engine) = rig();
    pc.other_program.store(true, Release);
    running(&pc, &engine);
    assert!(!pc.other_program.load(Acquire), "the other program lost it");

    let mut moved = lock(&pc.plugged).clone();
    lock(&pc.plugged).clear();
    until("losing it", || engine.live().inputs[0].is_none());
    (moved[0].guid, moved[0].path) = ("wheel 2".into(), Some("port 2".into()));
    *lock(&pc.plugged) = moved;
    engine.request_scan();
    until("coming back", || engine.live().inputs[0].is_some());
    assert_eq!(*lock(&pc.hidden), ["port 2"]);
}

#[test]
fn the_test_pull_is_gentle_and_ends() {
    let (pc, engine) = rig();
    until("connecting", || engine.live().inputs[0].is_some());
    engine.test_pull(-50.0);
    until("the end of the pull", || pc.stops.load(Acquire) > 0);
    let sent = lock(&pc.torque).clone();
    assert_eq!(sent.iter().min(), Some(&-1_500), "never above 1.5 Nm on a 10 Nm wheel");
}
