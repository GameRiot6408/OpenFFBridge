//! The window: getting mouse and keys from Windows, and deciding when a new picture is worth
//! drawing. When nothing moves and nobody looks, nothing is drawn at all.

// It does not recognise that both already are constant.
#![allow(clippy::missing_const_for_thread_local)]

mod bar;
mod canvas;
mod drive;
mod editor;
mod kit;
mod motion;
mod pages;
mod theme;
mod wheel_art;

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::sync::Arc;

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::*;
use windows::Win32::System::Ole::CF_UNICODETEXT;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, PCWSTR, w};

use crate::app::{App, Page, Tone};
use crate::core::config::Config;
#[cfg(feature = "demo")]
use crate::core::mapping::Control;
use crate::engine::{Backend, Status};
use crate::rt::now;
use crate::sys::Wide;
use bar::Hot;
use canvas::{Canvas, Rect, rect};
use drive::Drive;
use kit::{Key, NOWHERE, Pointer, Ui};
use motion::{ease_out, progress};

const CLASS: PCWSTR = w!("OpenFFBridge");
const TITLE: PCWSTR = w!("OpenFFBridge");
const WAKE: u32 = WM_APP + 1;
const EMERGENCY: i32 = 1;
const SIZE: (i32, i32) = (1160, 740);
const SMALLEST: (i32, i32) = (1000, 668);

struct Main {
    window: HWND,
    app: App,
    ui: Ui,
    canvas: Canvas,
    drive: Drive,
    page: Page,
    page_since: f64,
    from_right: bool,
    scroll: [f32; 2],
    /// "Remove from this PC" was pressed once.
    sure: bool,
    hot: Hot,
    active: bool,
    /// The picture on the screen is out of date.
    stale: bool,
    news_at: f64,
    drawn_at: f64,
    looked_at: f64,
    visible: bool,
    tabs_end: f32,
}

thread_local! {
    static MAIN: RefCell<Option<Main>> = const { RefCell::new(None) };
    /// Set to end the program after the current picture.
    static QUIT: Cell<bool> = const { Cell::new(false) };
}

fn close_now() {
    QUIT.set(true);
}

/// Shows the window and runs until it is closed. The answer is whether to start again.
pub fn run(backend: impl FnOnce(HWND) -> Result<Arc<dyn Backend>, String>, settings: PathBuf) -> Result<bool, String> {
    let window = create().map_err(crate::sys::explain("Windows did not make a window"))?;
    let backend = backend(window)?;
    let place = window.0.expose_provenance();
    let wake = Arc::new(move || {
        // SAFETY: posting to a window that may be gone already is allowed and does nothing.
        let _ = unsafe {
            PostMessageW(Some(HWND(std::ptr::with_exposed_provenance_mut(place))), WAKE, WPARAM(0), LPARAM(0))
        };
    });
    let app = App::new(backend, settings, wake);
    let canvas = Canvas::new(window).map_err(crate::sys::explain("Direct2D did not start"))?;
    let mut main = Main {
        window,
        app,
        ui: Ui::new(!animations()),
        canvas,
        drive: Drive::new(now()),
        page: Page::Drive,
        page_since: f64::NEG_INFINITY,
        from_right: true,
        scroll: [0.0; 2],
        sure: false,
        hot: Hot::None,
        active: true,
        stale: true,
        news_at: now(),
        drawn_at: 0.0,
        looked_at: 0.0,
        visible: true,
        tabs_end: 600.0,
    };
    // SAFETY: the window is ours.
    let hotkey =
        unsafe { RegisterHotKey(Some(window), EMERGENCY, MOD_CONTROL | MOD_SHIFT | MOD_NOREPEAT, VK_F12.0.into()) };
    if hotkey.is_err() {
        main.app.say("Another program uses Ctrl + Shift + F12, so it does not stop the force here.", Tone::Problem);
    }
    main.resize();
    // The first picture is ready before the window appears, so it never flashes white.
    main.draw();
    // SAFETY: the window is ours.
    let _ = unsafe { ShowWindow(window, SW_SHOWDEFAULT) };
    main.drive = Drive::new(now());
    MAIN.set(Some(main));

    message_loop();

    // Gone from the screen at once. Taking the wheel out of Windows takes a moment longer.
    // SAFETY: the window outlives everything that uses it.
    unsafe {
        let _ = ShowWindow(window, SW_HIDE);
        let start_again = MAIN.take().is_some_and(|main| main.app.start_again);
        let _ = DestroyWindow(window);
        Ok(start_again)
    }
}

/// Brings the window of a copy that is already running to the front.
pub fn show_running() -> bool {
    // SAFETY: only asks and shows.
    unsafe {
        let Ok(window) = FindWindowW(CLASS, PCWSTR::null()) else { return false };
        if IsIconic(window).as_bool() {
            let _ = ShowWindow(window, SW_RESTORE);
        }
        SetForegroundWindow(window).as_bool()
    }
}

pub fn complain(text: &str) {
    let text = Wide::new(text);
    // SAFETY: both texts outlive the call.
    unsafe { MessageBoxW(None, text.ptr(), TITLE, MB_OK | MB_ICONWARNING) };
}

fn create() -> windows::core::Result<HWND> {
    // SAFETY: the class and the window procedure live as long as the program.
    unsafe {
        let module = GetModuleHandleW(PCWSTR::null())?;
        let instance = HINSTANCE(module.0);
        let class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(procedure),
            hInstance: instance,
            hIcon: LoadIconW(Some(instance), PCWSTR(1 as _)).unwrap_or_default(),
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            lpszClassName: CLASS,
            ..Default::default()
        };
        RegisterClassExW(&class);
        let window = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            CLASS,
            TITLE,
            WS_OVERLAPPEDWINDOW,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            SIZE.0,
            SIZE.1,
            None,
            None,
            Some(instance),
            None,
        )?;
        let dark = BOOL::from(true);
        let _ = DwmSetWindowAttribute(
            window,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            std::ptr::from_ref(&dark).cast(),
            size_of::<BOOL>() as u32,
        );
        center(window);
        Ok(window)
    }
}

/// Puts the window in the middle of its screen, at a size that fits.
fn center(window: HWND) {
    // SAFETY: only asks about and moves our own window.
    unsafe {
        let scale = GetDpiForWindow(window).max(96) as f32 / 96.0;
        let mut screen = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !GetMonitorInfoW(MonitorFromWindow(window, MONITOR_DEFAULTTOPRIMARY), &mut screen).as_bool() {
            return;
        }
        let work = screen.rcWork;
        let (most_w, most_h) = (work.right - work.left, work.bottom - work.top);
        let w = ((SIZE.0 as f32 * scale) as i32).min(most_w);
        let h = ((SIZE.1 as f32 * scale) as i32).min(most_h);
        let (x, y) = (work.left + (most_w - w) / 2, work.top + (most_h - h) / 2);
        let _ = SetWindowPos(window, None, x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED);
    }
}

fn animations() -> bool {
    let mut on = BOOL::from(true);
    // SAFETY: the setting is one BOOL.
    let _ = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some(std::ptr::from_mut(&mut on).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    on.as_bool()
}

// ------------------------------------------------------------------ When to draw

fn message_loop() {
    let mut message = MSG::default();
    loop {
        // SAFETY: the usual message loop.
        unsafe {
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                if message.message == WM_QUIT {
                    return;
                }
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
        if QUIT.get() {
            return;
        }
        let pause = MAIN.with_borrow_mut(|main| main.as_mut().map_or(0.0, Main::turn));
        if pause > 0.0 {
            // SAFETY: waits for a message or until the time is up.
            unsafe {
                MsgWaitForMultipleObjectsEx(None, (pause * 1000.0).ceil() as u32, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
            }
        }
    }
}

/// Runs with the main window's state. Windows sometimes calls back in the middle of something, and
/// then there is nothing to do.
fn with_main(work: impl FnOnce(&mut Main)) {
    MAIN.with(|main| {
        if let Ok(mut main) = main.try_borrow_mut()
            && let Some(main) = main.as_mut()
        {
            work(main);
        }
    });
}

impl Main {
    /// Draws if there is a reason to. Returns how many seconds nothing has to be done.
    fn turn(&mut self) -> f64 {
        let time = now();
        #[cfg(feature = "demo")]
        if let Some(step) = crate::demo::next_step(time) {
            self.stale = true;
            match Page::ALL.iter().find(|(_, name)| name.eq_ignore_ascii_case(&step)) {
                Some((page, _)) => self.app.page = *page,
                None if step == "start" => self.app.start(),
                None if step == "brake" => self.app.assign(Control::Brake, 0),
                None if step == "again" => self.app.start_again = true,
                None if step == "panic" => panic!("a pretend mistake"),
                // SAFETY: none. It is there to see that a crash lets go of the wheel.
                None => unsafe { std::ptr::null_mut::<u8>().write_volatile(0) },
            }
        }
        if self.app.update() {
            self.news_at = time;
            self.stale |= pages::is_live(self.app.page) || self.app.live.status != Status::Idle;
        }
        if self.app.start_again {
            close_now();
        }
        if time - self.looked_at > 0.5 {
            self.looked_at = time;
            self.look_around();
        }
        if !self.visible {
            return 0.5;
        }
        // On a second screen, next to a game, half the pictures are plenty.
        let least = if self.active { 0.0 } else { 1.0 / 30.0 };
        let early = self.drawn_at + least - time;
        let due = self.stale || self.ui.moving || self.ui.again_at.is_some_and(|at| time >= at);
        if due && early <= 0.001 {
            self.canvas.wait_until_ready();
            self.draw();
            return 0.0;
        }
        if due {
            return early;
        }
        let calm = time - self.news_at > 1.5;
        let next = if calm { 0.05 } else { 0.008 };
        self.ui.again_at.map_or(next, |at| (at - time).clamp(0.001, next))
    }

    /// Is there anyone to draw for?
    fn look_around(&mut self) {
        self.ui.still = !animations();
        // SAFETY: only asks questions about windows.
        let visible = unsafe {
            let front = GetForegroundWindow();
            let covered = front != self.window && front != GetShellWindow() && !front.0.is_null() && {
                let (mut game, mut class) = (RECT::default(), [0u16; 16]);
                let mut screen = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
                let known = GetWindowRect(front, &mut game).is_ok()
                    && GetMonitorInfoW(MonitorFromWindow(self.window, MONITOR_DEFAULTTONEAREST), &mut screen).as_bool();
                GetClassNameW(front, &mut class);
                let s = screen.rcMonitor;
                known
                    && crate::sys::text(&class) != "WorkerW"
                    && game.left <= s.left
                    && game.top <= s.top
                    && game.right >= s.right
                    && game.bottom >= s.bottom
            };
            !IsIconic(self.window).as_bool() && !covered
        };
        if visible != self.visible {
            self.visible = visible;
            self.stale = true;
            self.app.engine.set_watched(visible);
        }
        if self.app.page == Page::Devices || self.app.live.status == Status::Idle {
            let state = crate::sys::hidhide::state();
            self.stale |= state != self.app.hidhide;
            self.app.hidhide = state;
        }
    }

    fn scale(&self) -> f32 {
        // SAFETY: only asks.
        unsafe { GetDpiForWindow(self.window) }.max(96) as f32 / 96.0
    }

    fn resize(&mut self) {
        let mut r = RECT::default();
        // SAFETY: only asks.
        if unsafe { GetClientRect(self.window, &mut r) }.is_ok() && r.right > 0 && r.bottom > 0 {
            self.canvas.resize(r.right as u32, r.bottom as u32, self.scale());
        }
        self.stale = true;
    }

    fn draw(&mut self) {
        let time = now();
        self.drawn_at = time;
        self.stale = false;
        let (width, height) = self.canvas.size();
        let window = rect(0.0, 0.0, width, height);
        if self.canvas.begin(theme::ASPHALT).is_err() {
            self.stale = true;
            return;
        }
        self.ui.begin(time);
        self.picture(window);
        if self.app.page != self.page {
            let place = |page| Page::ALL.iter().position(|(p, _)| *p == page);
            self.from_right = place(self.app.page) > place(self.page);
            (self.page, self.page_since, self.sure) = (self.app.page, time, false);
            self.stale = true;
        }
        self.ui.end();
        if !self.canvas.end().unwrap_or(false) {
            self.stale = true;
        }
    }

    fn picture(&mut self, window: Rect) {
        let Self { canvas: c, ui, app, drive, .. } = self;
        ui.covered = app.editing.is_some() || app.closing;
        let area = rect(0.0, bar::TOP, window.w, window.h - bar::TOP - bar::BOTTOM);
        let come = if ui.still { 1.0 } else { ease_out(progress(ui.now, self.page_since, 0.22)) };
        ui.moving |= come < 1.0;
        let shift = (1.0 - come) * if self.from_right { 22.0 } else { -22.0 };
        c.alpha = come;
        let place = area.shifted(shift, 0.0);
        match self.page {
            Page::Drive => drive.draw(c, ui, app, place, window),
            Page::Devices => pages::devices(c, ui, app, place, &mut self.scroll[0]),
            Page::Force => pages::force(c, ui, app, place),
            Page::Wheel => pages::wheel(c, ui, app, place, &mut self.sure),
            Page::Addons => pages::addons(c, ui, app, place),
            Page::Log => pages::log(c, ui, app, place, &mut self.scroll[1]),
        }
        let open = if ui.still { 1.0 } else { drive.opening(ui.now) };
        // SAFETY: only asks.
        let maximized = unsafe { IsZoomed(self.window) }.as_bool();
        c.alpha = open;
        bar::top(c, ui, app, window, self.hot, maximized, self.active);
        self.tabs_end = bar::tabs_end(c);
        c.alpha = open;
        bar::bottom(c, ui, app, window);
        if open > 0.99 {
            bar::message(c, ui, app, window);
        }
        ui.covered = false;
        editor::draw(c, ui, app, window);
        ui.draw_tip(c, window);
    }

    // -------------------------------------------------------------- What Windows tells

    fn point(&self, l: LPARAM) -> (f32, f32) {
        let scale = self.scale();
        let (x, y) = (l.0 as u32 as u16 as i16, (l.0 as u32 >> 16) as u16 as i16);
        (f32::from(x) / scale, f32::from(y) / scale)
    }

    fn mouse(&mut self, at: (f32, f32)) {
        self.ui.mouse = at;
        self.hot = Hot::None;
        self.stale = true;
    }

    fn key(&mut self, key: VIRTUAL_KEY) {
        // SAFETY: only asks.
        let shift = unsafe { GetKeyState(VK_SHIFT.0.into()) } < 0;
        match key {
            VK_TAB => self.ui.tab = if shift { -1 } else { 1 },
            VK_SPACE | VK_RETURN => self.ui.confirm = true,
            VK_LEFT => self.ui.keys.push(Key::Left),
            VK_RIGHT => self.ui.keys.push(Key::Right),
            VK_UP => self.ui.keys.push(Key::Up),
            VK_DOWN => self.ui.keys.push(Key::Down),
            VK_HOME => self.ui.keys.push(Key::Home),
            VK_END => self.ui.keys.push(Key::End),
            VK_PRIOR => self.ui.keys.push(Key::PageUp),
            VK_NEXT => self.ui.keys.push(Key::PageDown),
            VK_ESCAPE => self.ui.keys.push(Key::Escape),
            _ => return,
        }
        self.stale = true;
    }

    /// Which part of the window frame this is.
    fn part(&self, at: (f32, f32), maximized: bool) -> u32 {
        let (width, _) = self.canvas.size();
        if at.1 < 6.0 && !maximized && bar::caption_button(width, at) == Hot::None {
            return HTTOP;
        }
        match bar::caption_button(width, at) {
            Hot::Close => HTCLOSE,
            Hot::Maximize => HTMAXBUTTON,
            Hot::Minimize => HTMINBUTTON,
            Hot::None if at.1 < bar::TOP && at.0 > self.tabs_end => HTCAPTION,
            Hot::None => HTCLIENT,
        }
    }
}

unsafe extern "system" fn procedure(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // SAFETY: Windows passes matching parameters for each message.
    unsafe {
        match message {
            WM_NCCALCSIZE if w.0 != 0 => {
                // The title bar belongs to us. The other edges stay Windows' own, for resizing.
                let sizes = &mut *std::ptr::with_exposed_provenance_mut::<NCCALCSIZE_PARAMS>(l.0 as usize);
                let top = sizes.rgrc[0].top;
                DefWindowProcW(window, message, w, l);
                let dpi = GetDpiForWindow(window);
                let edge = windows::Win32::UI::HiDpi::GetSystemMetricsForDpi(SM_CYSIZEFRAME, dpi)
                    + windows::Win32::UI::HiDpi::GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi);
                sizes.rgrc[0].top = top + if IsZoomed(window).as_bool() { edge } else { 0 };
                LRESULT(0)
            }
            WM_NCHITTEST => {
                let usual = DefWindowProcW(window, message, w, l);
                if usual.0 as u32 != HTCLIENT {
                    return usual;
                }
                let mut at = POINT { x: l.0 as u32 as u16 as i16 as i32, y: (l.0 as u32 >> 16) as u16 as i16 as i32 };
                let _ = ScreenToClient(window, &mut at);
                let maximized = IsZoomed(window).as_bool();
                let mut part = HTCLIENT;
                with_main(|main| {
                    let scale = main.scale();
                    part = main.part((at.x as f32 / scale, at.y as f32 / scale), maximized);
                });
                LRESULT(part as isize)
            }
            WM_NCMOUSEMOVE => {
                let hot = match w.0 as u32 {
                    HTCLOSE => Hot::Close,
                    HTMAXBUTTON => Hot::Maximize,
                    HTMINBUTTON => Hot::Minimize,
                    _ => Hot::None,
                };
                let mut follow = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE | TME_NONCLIENT,
                    hwndTrack: window,
                    dwHoverTime: 0,
                };
                let _ = TrackMouseEvent(&mut follow);
                with_main(|main| {
                    if main.hot != hot || main.ui.mouse != NOWHERE {
                        main.mouse(NOWHERE);
                        main.hot = hot;
                    }
                });
                DefWindowProcW(window, message, w, l)
            }
            WM_NCMOUSELEAVE => {
                with_main(|main| main.mouse(NOWHERE));
                DefWindowProcW(window, message, w, l)
            }
            WM_NCLBUTTONDOWN if matches!(w.0 as u32, HTCLOSE | HTMAXBUTTON | HTMINBUTTON) => LRESULT(0),
            WM_NCLBUTTONUP if matches!(w.0 as u32, HTCLOSE | HTMAXBUTTON | HTMINBUTTON) => {
                let command = match w.0 as u32 {
                    HTCLOSE => SC_CLOSE,
                    HTMINBUTTON => SC_MINIMIZE,
                    _ if IsZoomed(window).as_bool() => SC_RESTORE,
                    _ => SC_MAXIMIZE,
                };
                let _ = PostMessageW(Some(window), WM_SYSCOMMAND, WPARAM(command as usize), LPARAM(0));
                LRESULT(0)
            }
            WM_MOUSEMOVE => {
                let mut follow = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: window,
                    dwHoverTime: 0,
                };
                let _ = TrackMouseEvent(&mut follow);
                with_main(|main| main.mouse(main.point(l)));
                LRESULT(0)
            }
            WM_MOUSELEAVE => {
                with_main(|main| main.mouse(NOWHERE));
                LRESULT(0)
            }
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                SetCapture(window);
                with_main(|main| {
                    main.mouse(main.point(l));
                    (main.ui.down, main.ui.pressed) = (true, true);
                    // Down and up can come before the next picture, and both have to be seen.
                    main.draw();
                });
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                let _ = ReleaseCapture();
                with_main(|main| {
                    main.mouse(main.point(l));
                    (main.ui.down, main.ui.released) = (false, true);
                    main.draw();
                });
                LRESULT(0)
            }
            WM_CAPTURECHANGED => {
                with_main(|main| (main.ui.down, main.stale) = (false, true));
                LRESULT(0)
            }
            WM_MOUSEWHEEL => {
                let turned = f32::from((w.0 as u32 >> 16) as u16 as i16) / 120.0;
                with_main(|main| (main.ui.scroll, main.stale) = (main.ui.scroll + turned, true));
                LRESULT(0)
            }
            WM_KEYDOWN => {
                with_main(|main| main.key(VIRTUAL_KEY(w.0 as u16)));
                LRESULT(0)
            }
            WM_SETCURSOR if l.0 as u32 & 0xFFFF == HTCLIENT => {
                let mut pointer = Pointer::Arrow;
                with_main(|main| pointer = main.ui.pointer);
                let shape = if pointer == Pointer::Hand { IDC_HAND } else { IDC_ARROW };
                SetCursor(LoadCursorW(None, shape).ok());
                LRESULT(1)
            }
            WM_ERASEBKGND => LRESULT(1),
            WM_PAINT => {
                let _ = ValidateRect(Some(window), None);
                with_main(|main| main.stale = true);
                LRESULT(0)
            }
            WM_SIZE => {
                if w.0 as u32 != SIZE_MINIMIZED {
                    with_main(|main| {
                        main.resize();
                        main.draw();
                    });
                }
                with_main(|main| main.looked_at = 0.0);
                LRESULT(0)
            }
            // While the window is moved or resized, Windows runs a loop of its own.
            WM_ENTERSIZEMOVE => {
                SetTimer(Some(window), 1, 15, None);
                LRESULT(0)
            }
            WM_EXITSIZEMOVE => {
                let _ = KillTimer(Some(window), 1);
                LRESULT(0)
            }
            WM_TIMER => {
                with_main(|main| _ = main.turn());
                LRESULT(0)
            }
            WM_GETMINMAXINFO => {
                let limits = &mut *std::ptr::with_exposed_provenance_mut::<MINMAXINFO>(l.0 as usize);
                let scale = GetDpiForWindow(window).max(96) as f32 / 96.0;
                limits.ptMinTrackSize =
                    POINT { x: (SMALLEST.0 as f32 * scale) as i32, y: (SMALLEST.1 as f32 * scale) as i32 };
                LRESULT(0)
            }
            WM_DPICHANGED => {
                let r = &*std::ptr::with_exposed_provenance::<RECT>(l.0 as usize);
                let (w, h) = (r.right - r.left, r.bottom - r.top);
                let _ = SetWindowPos(window, None, r.left, r.top, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
                with_main(Main::resize);
                LRESULT(0)
            }
            WM_ACTIVATE => {
                with_main(|main| (main.active, main.stale, main.looked_at) = (w.0 & 0xFFFF != 0, true, 0.0));
                DefWindowProcW(window, message, w, l)
            }
            WM_HOTKEY if w.0 as i32 == EMERGENCY => {
                with_main(|main| {
                    if main.app.live.status == Status::Running {
                        main.app.engine.emergency_stop("You pressed Ctrl + Shift + F12.");
                        main.stale = true;
                    }
                });
                LRESULT(0)
            }
            WM_DEVICECHANGE => {
                with_main(|main| main.app.engine.request_scan());
                LRESULT(1)
            }
            WAKE => LRESULT(0),
            WM_CLOSE => {
                let mut driving = false;
                with_main(|main| {
                    driving = main.app.live.status == Status::Running && !main.app.closing;
                    (main.app.closing, main.stale) = (driving, true);
                });
                if !driving {
                    close_now();
                }
                LRESULT(0)
            }
            WM_ENDSESSION if w.0 != 0 => {
                // Windows is shutting down and will not wait for the message loop.
                drop(MAIN.take());
                LRESULT(0)
            }
            _ => DefWindowProcW(window, message, w, l),
        }
    }
}

// ------------------------------------------------------------------ Small services

/// Through Explorer, so the browser does not run as administrator just because this program does.
fn open(address: &str) {
    let _ = std::process::Command::new("explorer.exe").arg(address).spawn();
}

fn copy(text: &str) {
    let text = Wide::new(text);
    // SAFETY: the memory is handed over to the clipboard if that takes it.
    unsafe {
        if OpenClipboard(None).is_err() {
            return;
        }
        let _ = EmptyClipboard();
        if let Ok(memory) = GlobalAlloc(GMEM_MOVEABLE, text.bytes().len()) {
            let place = GlobalLock(memory);
            if !place.is_null() {
                place.cast::<u8>().copy_from_nonoverlapping(text.bytes().as_ptr(), text.bytes().len());
                let _ = GlobalUnlock(memory);
                let _ = SetClipboardData(CF_UNICODETEXT.0.into(), Some(HANDLE(memory.0)));
            }
        }
        let _ = CloseClipboard();
    }
}

/// Where the settings are, for [`run`].
pub fn settings() -> PathBuf {
    Config::default_path()
}
