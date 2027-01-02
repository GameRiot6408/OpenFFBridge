//! What the program knows and what it can do, without how it looks.

use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;

use windows::Win32::System::SystemInformation::GetLocalTime;

use crate::core::assign::{self, Phase, Session, steer_with_the_wheel};
use crate::core::config::{Config, Place};
use crate::core::devices::reconcile;
use crate::core::mapping::{Control, Reading, Rule};
use crate::engine::{Backend, Engine, Live, Notice, Status};
use crate::rt::now;
use crate::sys::flatshift_addon::{self, AddonInfo, AddonState};
use crate::sys::installer::{Installed, install_hidhide};
use crate::sys::telemetry::{TelemetryBridge, TelemetryLive};
use crate::sys::{self, hidhide, maestro};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Drive,
    Devices,
    Force,
    Wheel,
    Addons,
    Log,
}

impl Page {
    pub const ALL: [(Page, &str); 6] = [
        (Page::Drive, "Drive"),
        (Page::Devices, "Devices"),
        (Page::Force, "Force"),
        (Page::Wheel, "Wheel"),
        (Page::Addons, "Addons"),
        (Page::Log, "Log"),
    ];
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Good,
    Problem,
}

/// One thing the user should read now.
#[derive(Clone, Debug, PartialEq)]
pub struct Message {
    pub text: String,
    pub tone: Tone,
    pub since: f64,
}

/// One control that is being assigned or fine-tuned.
pub struct Editing {
    pub control: Control,
    pub index: usize,
    /// Waiting for the user to move something.
    pub session: Option<Session>,
}

/// This program starts itself with this after it has installed HidHide.
pub const HIDHIDE_IS_NEW: &str = "--hidhide-is-new";

/// How far the installation of HidHide is.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Installing {
    pub running: bool,
    pub text: String,
    pub part: f32,
    pub result: Option<Result<bool, String>>,
}

/// How far the installation or update of the FlatShift Configurator addon is.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AddonInstalling {
    pub running: bool,
    pub text: String,
    pub part: f32,
    pub result: Option<Result<AddonInfo, String>>,
}

pub struct App {
    pub engine: Engine,
    pub config: Config,
    pub live: Live,
    pub telemetry: TelemetryBridge,
    pub telemetry_live: TelemetryLive,
    pub flatshift_addon: AddonState,
    pub addon_installing: Arc<Mutex<AddonInstalling>>,
    /// For each device in the settings, whether it is plugged in.
    pub plugged: Vec<bool>,
    pub page: Page,
    pub message: Option<Message>,
    pub editing: Option<Editing>,
    /// The window should close, but a game is still using the wheel.
    pub closing: bool,
    pub log: VecDeque<(String, String)>,
    /// The same on disk, because after a crash there is no window to copy it from.
    log_file: Option<File>,
    /// The first look for devices is done.
    pub looked: bool,
    pub hidhide: hidhide::State,
    pub installing: Arc<Mutex<Installing>>,
    /// The program should end and start again.
    pub start_again: bool,
    path: PathBuf,
    save_at: Option<f64>,
    wake: Arc<dyn Fn() + Send + Sync>,
}

impl App {
    /// `wake` is called from other threads when there is something new to show.
    pub fn new(backend: Arc<dyn Backend>, path: PathBuf, wake: Arc<dyn Fn() + Send + Sync>) -> Self {
        let mut trouble = None;
        let config = Config::load(&path).unwrap_or_else(|problem| {
            // Never overwrite settings that could not be read. Somebody may want to repair them.
            let kept = path.with_extension("damaged.json");
            let _ = fs::copy(&path, &kept);
            trouble = Some(format!("Your settings could not be read, so these are the defaults. ({problem})"));
            Config::default()
        });
        let waker = wake.clone();
        let engine = Engine::new(backend, config.clone(), move || waker());
        let telemetry = TelemetryBridge::new(config.telemetry.clone(), wake.clone());
        let folder = path.parent().map(PathBuf::from).unwrap_or_default();
        let flatshift_addon = flatshift_addon::state(&folder);
        let mut app = Self {
            engine,
            live: Live::default(),
            telemetry,
            telemetry_live: TelemetryLive::default(),
            flatshift_addon,
            addon_installing: Arc::default(),
            plugged: vec![false; config.devices.len()],
            config,
            page: Page::Drive,
            message: None,
            editing: None,
            closing: false,
            log: VecDeque::new(),
            log_file: new_log(&path),
            looked: false,
            hidhide: hidhide::state(),
            installing: Arc::default(),
            start_again: false,
            path,
            save_at: None,
            wake,
        };
        app.note(format!("OpenFFBridge {} on {}", env!("CARGO_PKG_VERSION"), sys::windows_version()));
        if std::env::args().any(|a| a == HIDHIDE_IS_NEW) {
            app.page = Page::Devices;
            app.say("HidHide is installed and ready.", Tone::Good);
        }
        if let Some(trouble) = trouble {
            app.say(trouble, Tone::Problem);
        }
        app
    }

    /// Takes in what happened since the last time. Returns whether there is anything new to see.
    pub fn update(&mut self) -> bool {
        let mut news = false;
        for notice in self.engine.notices() {
            self.handle(notice);
            news = true;
        }
        let live = self.engine.live();
        news |= live != self.live;
        self.live = live;
        let tlive = self.telemetry.live();
        news |= tlive != self.telemetry_live;
        self.telemetry_live = tlive;
        self.follow_assignment();
        self.follow_installation();
        self.follow_addon_installation();
        if self.save_at.is_some_and(|at| now() >= at) {
            self.save();
        }
        news
    }

    fn handle(&mut self, notice: Notice) {
        match notice {
            Notice::Log(text) => self.note(text),
            Notice::Devices(found) => {
                let (pairs, changed) = reconcile(&mut self.config.devices, &found);
                let steers = steer_with_the_wheel(&mut self.config, &found, &pairs);
                self.plugged = pairs.iter().map(Option::is_some).collect();
                self.looked = true;
                if changed || steers {
                    self.edit(|_| {});
                }
            }
            Notice::Connected(name) => self.note(format!("{name} is connected.")),
            Notice::Disconnected(name) => {
                self.note(format!("{name} was unplugged."));
                if self.live.status == Status::Running {
                    self.say(format!("{name} was unplugged. It reconnects by itself."), Tone::Problem);
                }
            }
            Notice::Started => {
                self.note("The bridge is running.");
                self.message = None;
            }
            Notice::Ended => {
                self.note("The bridge has stopped.");
                self.message = None;
            }
            Notice::StartFailed(problem) => self.say(problem, Tone::Problem),
            Notice::NotHidden(problem) => self.say(problem, Tone::Problem),
            Notice::Calmed => self.say("The wheel was shaking, so the force was turned down for a moment.", Tone::Good),
            Notice::Stopped(reason) => self.note(format!("The force is off. {reason}")),
        }
    }

    pub fn note(&mut self, text: impl Into<String>) {
        // SAFETY: only returns values.
        let t = unsafe { GetLocalTime() };
        if self.log.len() >= 500 {
            self.log.pop_front();
        }
        let (time, text) = (format!("{:02}:{:02}:{:02}", t.wHour, t.wMinute, t.wSecond), text.into());
        if let Some(file) = &mut self.log_file {
            let _ = writeln!(file, "{time}  {text}");
        }
        self.log.push_back((time, text));
    }

    pub fn say(&mut self, text: impl Into<String>, tone: Tone) {
        let text = text.into();
        self.note(text.clone());
        self.message = Some(Message { text, tone, since: now() });
    }

    // -------------------------------------------------------------- Settings

    /// Changes the settings. They apply at once and are written to disk a moment later.
    pub fn edit(&mut self, change: impl FnOnce(&mut Config)) {
        change(&mut self.config);
        self.engine.configure(self.config.clone());
        self.telemetry.configure(self.config.telemetry.clone());
        self.save_at = Some(now() + 0.6);
        self.plugged.resize(self.config.devices.len(), false);
    }

    fn save(&mut self) {
        self.save_at = None;
        if let Err(problem) = self.config.save(&self.path) {
            self.say(format!("Your settings could not be saved: {problem}"), Tone::Problem);
        }
    }

    pub fn folder(&self) -> PathBuf {
        self.path.parent().map(PathBuf::from).unwrap_or_default()
    }

    /// What this device sends right now.
    pub fn reading(&self, device: usize) -> Option<Reading> {
        let device = self.config.devices.get(device).filter(|d| d.enabled)?;
        let slot = self.config.devices.iter().filter(|d| d.enabled).position(|d| d.stable_id == device.stable_id)?;
        *self.live.inputs.get(slot)?
    }

    /// What a control's source reads right now, as the device sends it.
    pub fn raw(&self, rule: &Rule) -> Option<f64> {
        let device = self.config.devices.iter().position(|d| d.stable_id == rule.source_device_id)?;
        self.reading(device).map(|r| f64::from(r.axes[rule.source_index.min(7)]))
    }

    // -------------------------------------------------------------- Actions

    pub fn start(&mut self) {
        if let Some(problem) = self.config.problems().into_iter().next() {
            self.page = match problem.place {
                Place::Drive => Page::Drive,
                Place::Devices => Page::Devices,
                Place::Force => Page::Force,
                Place::Wheel => Page::Wheel,
            };
            self.say(problem.text, Tone::Problem);
            return;
        }
        if self.config.force_feedback.enabled && !self.config.force_feedback.reviewed && self.page != Page::Force {
            self.page = Page::Force;
            self.say("Check how strong your wheel may pull, then press Start bridge again.", Tone::Good);
            return;
        }
        if !self.config.force_feedback.reviewed {
            self.edit(|c| c.force_feedback.reviewed = true);
        }
        self.message = None;
        self.engine.start();
    }

    pub fn assign(&mut self, control: Control, index: usize) {
        self.editing = Some(Editing { control, index, session: None });
        if self.config.rule(control, index).is_none() {
            self.listen();
        }
    }

    /// Waits for the user to move whatever should drive the control that is being edited.
    pub fn listen(&mut self) {
        let count = self.config.devices.iter().filter(|d| d.enabled).count();
        let readings = &self.live.inputs[..count.min(self.live.inputs.len())];
        if let Some(editing) = &mut self.editing {
            editing.session = Some(Session::new(editing.control, editing.index, readings));
        }
    }

    fn follow_assignment(&mut self) {
        let count = self.config.devices.iter().filter(|d| d.enabled).count();
        let readings = &self.live.inputs[..count.min(self.live.inputs.len())];
        let Some(editing) = &mut self.editing else { return };
        let Some(session) = &mut editing.session else { return };
        let Phase::Done(source) = session.update(readings) else { return };
        let device = self.config.devices.iter().filter(|d| d.enabled).nth(source.slot);
        let rule = device.and_then(|d| session.rule(&d.stable_id, &d.name));
        editing.session = None;
        if let Some(rule) = rule {
            let text = format!("{} is now {} of {}.", name_of(&rule), describe(&rule), rule.source_device_name);
            self.edit(|c| assign::replace(&mut c.mappings, rule));
            self.note(text);
        }
    }

    pub fn unassign(&mut self) {
        if let Some(editing) = self.editing.take() {
            self.edit(|c| _ = assign::clear(&mut c.mappings, editing.control, editing.index));
        }
    }

    /// The lowest button of the virtual wheel that nothing presses yet. 13 and 14 are the paddles.
    pub fn free_button(&self) -> Option<usize> {
        (0..128).filter(|i| !matches!(i, 12 | 13)).find(|i| self.config.rule(Control::Button, *i).is_none())
    }

    pub fn install_hidhide(&mut self) {
        let state = self.installing.clone();
        *lock(&state) = Installing { running: true, text: "Starting…".into(), ..Default::default() };
        let wake = self.wake.clone();
        thread::spawn(move || {
            let result = install_hidhide(&|text, part| {
                let mut state = lock(&state);
                (state.text, state.part) = (text.into(), part);
                drop(state);
                wake();
            });
            let mut state = lock(&state);
            state.running = false;
            state.result = Some(result.map(|done| done == Installed::RestartNeeded));
            drop(state);
            wake();
        });
    }

    fn follow_installation(&mut self) {
        let Some(result) = lock(&self.installing).result.take() else { return };
        self.hidhide = hidhide::state();
        match result {
            Ok(needs_restart) if needs_restart || self.hidhide != hidhide::State::Ready => {
                self.say("HidHide is installed. Restart your PC once, then it works.", Tone::Good);
            }
            // It only knows programs that were started after it.
            Ok(_) if self.live.status == Status::Idle => self.start_again = true,
            Ok(_) => self.say("HidHide is installed. Close OpenFFBridge and open it again to use it.", Tone::Good),
            Err(problem) => self.say(problem, Tone::Problem),
        }
    }

    pub fn install_flatshift_addon(&mut self) {
        if lock(&self.addon_installing).running {
            return;
        }
        let state = self.addon_installing.clone();
        *lock(&state) = AddonInstalling { running: true, text: "Starting…".into(), ..Default::default() };
        let folder = self.folder();
        let wake = self.wake.clone();
        thread::spawn(move || {
            let result = flatshift_addon::install_or_update(&folder, &|text, part| {
                let mut st = lock(&state);
                (st.text, st.part) = (text.into(), part);
                drop(st);
                wake();
            });
            let mut st = lock(&state);
            st.running = false;
            st.result = Some(result);
            drop(st);
            wake();
        });
    }

    fn follow_addon_installation(&mut self) {
        let Some(result) = lock(&self.addon_installing).result.take() else { return };
        self.flatshift_addon = flatshift_addon::state(&self.folder());
        match result {
            Ok(info) => {
                let ver = if !info.beta_version.is_empty() {
                    info.beta_version
                } else if !info.stable_version.is_empty() {
                    info.stable_version
                } else {
                    "latest".into()
                };
                self.say(format!("FlatShift Configurator ({ver}) is installed and ready offline."), Tone::Good);
            }
            Err(problem) => self.say(problem, Tone::Problem),
        }
    }

    pub fn uninstall_flatshift_addon(&mut self) {
        match flatshift_addon::uninstall(&self.folder()) {
            Ok(()) => {
                self.flatshift_addon = AddonState::NotInstalled;
                self.say("FlatShift Configurator addon removed.", Tone::Good);
            }
            Err(problem) => self.say(problem, Tone::Problem),
        }
    }

    pub fn open_flatshift_configurator(&mut self) {
        // Release the shifter COM port first so Web Serial inside the configurator connects immediately.
        let was_running = self.config.telemetry.enabled && !self.telemetry_live.paused;
        if was_running {
            self.telemetry.set_paused(true);
        }
        match flatshift_addon::launch_installed(&self.folder()) {
            Ok(_) => {
                if was_running {
                    self.say(
                        "FlatShift Configurator opened. Telemetry paused so USB serial is free — press Resume when done.",
                        Tone::Good,
                    );
                } else {
                    self.note("Opened local FlatShift Configurator.");
                }
            }
            Err(problem) => {
                if was_running {
                    self.telemetry.set_paused(false);
                }
                self.say(problem, Tone::Problem);
            }
        }
    }

    pub fn toggle_telemetry_pause(&mut self) {
        let next = !self.telemetry_live.paused;
        self.telemetry.set_paused(next);
    }

    pub fn send_shifter_command(&mut self, cmd: impl Into<String>) {
        self.telemetry.send_command(cmd);
    }

    /// Takes everything out of Windows that this program ever put there. The program itself is one
    /// file, which the user can delete.
    pub fn remove_everything(&mut self) -> Result<(), String> {
        hidhide::unhide()?;
        maestro::driver::uninstall()?;
        self.save_at = None;
        let _ = fs::remove_dir_all(self.folder());
        Ok(())
    }
}

impl Drop for App {
    fn drop(&mut self) {
        if self.save_at.is_some() {
            self.save();
        }
    }
}

/// A fresh log next to the settings. The one of the last time is kept, as it may tell of a crash.
fn new_log(settings: &Path) -> Option<File> {
    let file = settings.with_file_name("log.txt");
    let _ = fs::create_dir_all(settings.parent()?);
    let _ = fs::rename(&file, settings.with_file_name("log-before.txt"));
    File::create(file).ok()
}

pub fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The control a rule drives, as the user knows it.
pub fn name_of(rule: &Rule) -> String {
    control_name(rule.target, rule.target_index)
}

pub fn control_name(control: Control, index: usize) -> String {
    match (control, index) {
        (Control::Button, 12) => "Shift down".into(),
        (Control::Button, 13) => "Shift up".into(),
        (Control::Button, _) => format!("Button {}", index + 1),
        _ => control.label().into(),
    }
}

/// Where a rule gets its value from, such as "axis Y".
pub fn describe(rule: &Rule) -> String {
    use crate::core::mapping::InputKind;
    const AXES: [&str; 8] = ["X", "Y", "Z", "Rx", "Ry", "Rz", "slider 1", "slider 2"];
    match rule.source_kind {
        InputKind::Axis => format!("axis {}", AXES[rule.source_index.min(7)]),
        InputKind::Button => format!("button {}", rule.source_index + 1),
        InputKind::Pov => "the D-pad".into(),
    }
}
