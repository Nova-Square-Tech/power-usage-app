//! Rigjoule: live PC power draw, usage and temperatures on the taskbar, in a widget and in a detail view.
#![windows_subsystem = "windows"]
mod check;
mod draw;
mod link;
mod sensors;
mod service;
mod setup;
mod store;
mod view;

use draw::{Canvas, Rect, Surface, SURFACE};
use sensors::{Sample, Sensors, Shared, CPU, GPU, IGPU};
use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use view::{Action, Page};
use windows::core::{w, BOOL, HSTRING, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

const NEW_SAMPLE: u32 = WM_APP + 1;
const TRAY: u32 = WM_APP + 2;
const SHOW: u32 = WM_APP + 3;
const QUIT: u32 = WM_APP + 4;
const SETUP_DONE: u32 = WM_APP + 5;
const NONE: HWND = HWND(std::ptr::null_mut());
static STOP: AtomicBool = AtomicBool::new(false);

/// Everything belongs to the window thread. No borrow is held across a call that can send messages.
struct App {
    shared: &'static Shared,
    canvas: Canvas,
    main: Cell<HWND>,
    details: Cell<HWND>,
    widget: Cell<HWND>,
    bar: Cell<HWND>,
    /// The taskbar the readout belongs to. It changes when Explorer restarts.
    taskbar: Cell<HWND>,
    page: RefCell<Option<Surface>>,
    hits: RefCell<Vec<(Rect, Action)>>,
    charts: RefCell<Vec<Rect>>,
    scale: Cell<f32>,
    mouse: Cell<Option<(f32, f32)>>,
    hover: Cell<bool>,
    focus: Cell<Option<Action>>,
    monthly: Cell<bool>,
    in_settings: Cell<bool>,
    starts: Cell<bool>,
    messages: RefCell<[String; 3]>,
    installed: Cell<bool>,
    installing: Cell<bool>,
    edits: Cell<[HWND; view::FIELDS]>,
    font: Cell<(i32, HFONT)>,
    field_brush: HBRUSH,
    area: Cell<RECT>,
    tray_text: RefCell<String>,
    tray_icon: Cell<HICON>,
    taskbar_created: u32,
}

thread_local!(static APP: Cell<Option<&'static App>> = const { Cell::new(None) });
fn app() -> Option<&'static App> { APP.get() }

fn main() {
    std::panic::set_hook(Box::new(|e| store::log(&format!("Crash: {e}"))));
    let args: Vec<String> = std::env::args().skip(1).collect();
    let has = |a: &str| args.iter().any(|x| x == a);
    if has("--service") { return service::run(); }
    if has("--read-sensors") { return service::once(); }
    if has("--setup-sensors") { std::process::exit(setup::setup() as i32); }
    if has("--remove-sensors-now") { std::process::exit(setup::remove() as i32); }
    if has("--remove-sensors") { std::process::exit(setup::run_elevated(w!("--remove-sensors-now"), 0) as i32); }
    if has("--dump") { return check::dump(); }
    if has("--render") {
        if let Err(e) = check::render(&args[1], args.get(2)) { println!("{e}"); }
        return;
    }
    unsafe {
        let show = CreateEventW(None, false, false, w!(r"Local\Rigjoule.Show")).unwrap();
        let quit = CreateEventW(None, false, false, w!(r"Local\Rigjoule.Quit")).unwrap();
        let _mutex = CreateMutexW(None, true, w!(r"Local\Rigjoule.Instance"));
        let running = GetLastError() == ERROR_ALREADY_EXISTS;
        if has("--quit") { if running { let _ = SetEvent(quit); } return; }
        if running { let _ = SetEvent(show); return; } // bring up the detail view of the one already running
        store::take_over();
        if let Err(e) = run(has("--tray"), show, quit) { store::log(&format!("Could not start: {e}")); }
    }
}

unsafe fn run(tray_only: bool, show: HANDLE, quit: HANDLE) -> windows::core::Result<()> {
    let shared: &'static Shared = Box::leak(Box::new(Shared { sample: Default::default(), stats: Default::default(), settings: store::Settings::load().into(), log: store::EnergyLog::open(store::beside("Rigjoule.history.csv")) }));
    let a: &'static App = Box::leak(Box::new(App {
        shared, canvas: Canvas::new()?, main: Cell::new(NONE), details: Cell::new(NONE), widget: Cell::new(NONE), bar: Cell::new(NONE), taskbar: Cell::new(NONE),
        page: Default::default(), hits: Default::default(), charts: Default::default(), scale: Cell::new(1.0), mouse: Cell::new(None), hover: Cell::new(false), focus: Cell::new(None),
        monthly: Cell::new(false), in_settings: Cell::new(false), starts: Cell::new(false), messages: Default::default(), installed: Cell::new(false), installing: Cell::new(false), edits: Cell::new([NONE; view::FIELDS]),
        font: Cell::new((0, HFONT::default())), field_brush: CreateSolidBrush(COLORREF(0x262626)), area: Cell::new(RECT::default()),
        tray_text: Default::default(), tray_icon: Cell::new(HICON::default()), taskbar_created: RegisterWindowMessageW(w!("TaskbarCreated")),
    }));
    APP.set(Some(a));

    let module = GetModuleHandleW(None)?;
    let icon = |size| LoadImageW(Some(module.into()), PCWSTR(1 as _), IMAGE_ICON, size, size, LR_DEFAULTCOLOR).map(|h| HICON(h.0)).unwrap_or_default();
    for (name, proc) in [(w!("RigjouleMain"), main_proc as unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT), (w!("RigjouleDetails"), details_proc), (w!("RigjouleWidget"), widget_proc), (w!("RigjouleReadout"), bar_proc)] {
        RegisterClassExW(&WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32, style: CS_DBLCLKS, lpfnWndProc: Some(proc), hInstance: module.into(), lpszClassName: name,
            hCursor: LoadCursorW(None, IDC_ARROW)?, hIcon: icon(GetSystemMetrics(SM_CXICON)), hIconSm: icon(GetSystemMetrics(SM_CXSMICON)), ..Default::default()
        });
    }
    // A normal hidden window rather than a message-only one, so it hears about shutdown and display changes.
    a.main.set(CreateWindowExW(WS_EX_TOOLWINDOW, w!("RigjouleMain"), w!("Rigjoule background"), WS_POPUP, 0, 0, 0, 0, None, None, Some(module.into()), None)?);
    a.details.set(CreateWindowExW(WS_EX_CONTROLPARENT, w!("RigjouleDetails"), w!("Rigjoule"), WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN, CW_USEDEFAULT, CW_USEDEFAULT, 1264, 680, None, None, Some(module.into()), None)?);
    let dark = BOOL(1);
    let _ = DwmSetWindowAttribute(a.details.get(), DWMWA_USE_IMMERSIVE_DARK_MODE, &dark as *const _ as _, 4);
    let mut edits = [NONE; view::FIELDS];
    for e in &mut edits {
        *e = CreateWindowExW(WINDOW_EX_STYLE(0), w!("EDIT"), None, WS_CHILD | WINDOW_STYLE((ES_RIGHT | ES_AUTOHSCROLL) as u32), 0, 0, 10, 10, Some(a.details.get()), None, Some(module.into()), None)?;
    }
    SendMessageW(edits[1], EM_SETLIMITTEXT, Some(WPARAM(5)), None);
    a.edits.set(edits);

    let main = a.main.get().0 as isize;
    std::thread::Builder::new().name("Sensors".into()).spawn(move || sense(shared, main)).unwrap();
    let events = [show.0 as isize, quit.0 as isize];
    std::thread::spawn(move || loop {
        let hit = WaitForMultipleObjects(&events.map(|h| HANDLE(h as _)), false, INFINITE);
        let _ = PostMessageW(Some(HWND(main as _)), if hit == WAIT_OBJECT_0 { SHOW } else { QUIT }, WPARAM(0), LPARAM(0));
    });

    a.tray(NIM_ADD);
    a.apply_layout();
    SetTimer(Some(a.main.get()), 1, 500, None);
    if !tray_only { a.show_details(); }

    let mut m = MSG::default();
    while GetMessageW(&mut m, None, 0, 0).as_bool() {
        // The edit boxes would keep these keys to themselves.
        if m.message == WM_KEYDOWN && a.edits.get().contains(&m.hwnd) && [VK_TAB.0, VK_RETURN.0, VK_ESCAPE.0].contains(&(m.wParam.0 as u16)) { a.key(m.wParam.0 as u16); continue; }
        let _ = TranslateMessage(&m);
        DispatchMessageW(&m);
    }
    Ok(())
}

/// The sensor thread.
fn sense(shared: &'static Shared, main: isize) {
    let mut sensors = Sensors::new();
    let mut next_save = store::unix_now() + 60.0;
    loop {
        std::thread::sleep(std::time::Duration::from_secs(1));
        if STOP.load(Ordering::Relaxed) { return; }
        let settings = shared.settings.lock().unwrap().clone();
        let s = sensors.read(&settings);
        let now = s.time;
        shared.record(s);
        if now >= next_save || next_save - now > 120.0 { shared.log.save(); next_save = now + 60.0; } // the second test covers a clock set back
        unsafe { let _ = PostMessageW(Some(HWND(main as _)), NEW_SAMPLE, WPARAM(0), LPARAM(0)); }
    }
}

fn dpi_scale(h: HWND) -> f32 { (unsafe { GetDpiForWindow(h) }).max(96) as f32 / 96.0 }
fn window_rect(h: HWND) -> RECT { let mut r = RECT::default(); unsafe { let _ = GetWindowRect(h, &mut r); } r }
fn point(l: LPARAM) -> (i32, i32) { ((l.0 & 0xFFFF) as i16 as i32, (l.0 >> 16 & 0xFFFF) as i16 as i32) }

/// Shows a see-through window from a drawing. Rebuilt each time: it is small and drawn once a second.
unsafe fn present(h: HWND, size: (f32, f32), canvas: &Canvas, paint: impl FnOnce(&Canvas)) {
    let k = dpi_scale(h);
    let (pw, ph) = ((size.0 * k).round() as i32, (size.1 * k).round() as i32);
    let Ok(s) = Surface::new(pw, ph) else { return };
    if canvas.frame(&s, k, None, paint).is_err() { return; }
    canvas.clipped.borrow_mut().clear();
    let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8 };
    let _ = UpdateLayeredWindow(h, None, None, Some(&SIZE { cx: pw, cy: ph }), Some(s.dc), Some(&POINT::default()), COLORREF(0), Some(&blend), ULW_ALPHA);
}

impl App {
    fn sample(&self) -> Option<Arc<Sample>> { self.shared.sample.lock().unwrap().clone() }
    fn settings(&self) -> store::Settings { self.shared.settings.lock().unwrap().clone() }
    fn change(&self, f: impl FnOnce(&mut store::Settings)) -> bool {
        let mut s = self.shared.settings.lock().unwrap();
        f(&mut s);
        s.save()
    }

    fn quit(&self) {
        STOP.store(true, Ordering::Relaxed);
        self.shared.log.save();
        self.tray(NIM_DELETE);
        unsafe { PostQuitMessage(0) };
    }

    // -------------------------------------------------------- detail view

    fn visible(&self) -> bool { unsafe { IsWindowVisible(self.details.get()).as_bool() } }
    fn redraw(&self) { if self.visible() { unsafe { let _ = InvalidateRect(Some(self.details.get()), None, false); } } }

    fn show_details(&self) {
        let h = self.details.get();
        unsafe {
            if !self.visible() { self.installed.set(setup::installed()); self.show_settings(false); self.fit_screen(); }
            let _ = ShowWindow(h, if IsIconic(h).as_bool() { SW_RESTORE } else { SW_SHOW });
            let _ = SetForegroundWindow(h);
        }
    }

    fn hide_details(&self) {
        unsafe { let _ = ShowWindow(self.details.get(), SW_HIDE); }
        self.page.take(); // the picture can be tens of megabytes at 4K
        self.mouse.set(None);
    }

    /// Sizes the window for the screen it is on. Keeps a size the user chose while the screen stays the same.
    fn fit_screen(&self) {
        let h = self.details.get();
        unsafe {
            let mut info = MONITORINFO { cbSize: 40, ..Default::default() };
            if !GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mut info).as_bool() || info.rcWork == self.area.get() || IsZoomed(h).as_bool() { return; }
            let a = info.rcWork;
            self.area.set(a);
            let k = dpi_scale(h);
            let (aw, ah) = ((a.right - a.left) as f32, (a.bottom - a.top) as f32);
            let w = aw.min((1264.0 * k).max(aw * 0.6));
            let t = ah.min((680.0 * k).max(w * 0.54));
            let _ = SetWindowPos(h, None, a.left + ((aw - w) / 2.0) as i32, a.top + ((ah - t) / 2.0) as i32, w as i32, t as i32, SWP_NOZORDER | SWP_NOACTIVATE);
        }
    }

    fn paint_details(&self) {
        let h = self.details.get();
        let mut ps = PAINTSTRUCT::default();
        let dc = unsafe { BeginPaint(h, &mut ps) };
        let mut r = RECT::default();
        unsafe { let _ = GetClientRect(h, &mut r); }
        let mut fields = vec![];
        if r.right > 0 && r.bottom > 0 {
            let mut page = self.page.borrow_mut();
            if page.as_ref().map_or(true, |s| (s.width, s.height) != (r.right, r.bottom)) { *page = Surface::new(r.right, r.bottom).ok(); }
            if let Some(surface) = page.as_ref() {
                let (sample, settings) = (self.sample(), self.settings());
                let st = self.shared.stats.lock().unwrap();
                let (started, peak, ws, secs) = (st.started, st.peak, st.watt_seconds, st.seconds);
                let history: Vec<(f64, f64)> = st.history.iter().copied().collect();
                drop(st);
                let messages = self.messages.borrow();
                let p = Page {
                    sample: sample.as_deref(), settings: &settings, log: &self.shared.log, started, peak, average: if secs > 0.0 { ws / secs } else { peak }, session_kwh: ws / 3_600_000.0,
                    history: &history, monthly: self.monthly.get(), in_settings: self.in_settings.get(), start_with_windows: self.starts.get(), messages: [&messages[0], &messages[1], &messages[2]], installed: self.installed.get(), installing: self.installing.get(),
                    mouse: self.mouse.get(), focus: self.focus.get(),
                };
                let scale = (r.right as f32 / view::WIDTH).min(r.bottom as f32 / view::height(&p)).max(0.1);
                self.scale.set(scale);
                let mut out = view::Output::default();
                let done = self.canvas.frame(surface, scale, Some(SURFACE), |c| out = view::page(c, &p, r.right as f32 / scale, r.bottom as f32 / scale));
                self.canvas.clipped.borrow_mut().clear();
                if let Err(e) = done { store::log(&format!("Could not draw: {e}")); }
                unsafe { let _ = BitBlt(dc, 0, 0, r.right, r.bottom, Some(surface.dc), 0, 0, SRCCOPY); }
                *self.hits.borrow_mut() = out.hits;
                *self.charts.borrow_mut() = out.charts;
                fields = out.fields;
            }
        }
        unsafe { let _ = EndPaint(h, &ps); }
        self.place_edits(&fields);
    }

    fn place_edits(&self, fields: &[Rect]) {
        let k = self.scale.get();
        let size = -(13.0 * k).round() as i32;
        unsafe {
            if !fields.is_empty() && self.font.get().0 != size {
                let new = CreateFontW(size, 0, 0, 0, 400, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY, 0, w!("Segoe UI"));
                for e in self.edits.get() { SendMessageW(e, WM_SETFONT, Some(WPARAM(new.0 as usize)), Some(LPARAM(1))); }
                let old = self.font.replace((size, new));
                let _ = DeleteObject(old.1.into());
            }
            for (i, e) in self.edits.get().into_iter().enumerate() {
                let want = fields.get(i).map(|f| ((((f.x + 6.0) * k) as i32), ((f.y + 5.0) * k) as i32, ((f.w - 12.0) * k) as i32, (18.5 * k) as i32));
                match want {
                    Some((x, y, w, t)) => {
                        let mut now = window_rect(e);
                        let mut p = POINT { x: now.left, y: now.top };
                        let _ = ScreenToClient(self.details.get(), &mut p);
                        now.right -= now.left; now.bottom -= now.top;
                        if (p.x, p.y, now.right, now.bottom) != (x, y, w, t) { let _ = MoveWindow(e, x, y, w, t, true); }
                        if !IsWindowVisible(e).as_bool() { let _ = ShowWindow(e, SW_SHOWNA); }
                    }
                    None => if GetWindowLongPtrW(e, GWL_STYLE) as u32 & WS_VISIBLE.0 != 0 { let _ = ShowWindow(e, SW_HIDE); },
                }
            }
        }
    }

    fn show_settings(&self, on: bool) {
        self.in_settings.set(on);
        self.focus.set(None);
        if on { self.load_fields(); } else {
            unsafe { let _ = SetFocus(Some(self.details.get())); }
            self.place_edits(&[]);
        }
        self.redraw();
    }

    fn load_fields(&self) {
        let s = self.settings();
        self.starts.set(store::starts_with_windows());
        self.messages.borrow_mut()[..2].fill(String::new());
        if !self.installing.get() { self.messages.borrow_mut()[2].clear(); }
        let text = [s.price.map_or(String::new(), |p| p.to_string()), s.currency, s.psu_efficiency.to_string(), s.board_watts.to_string(), s.fan_watts.to_string(), s.monitor_watts.to_string()];
        for (e, t) in self.edits.get().iter().zip(text) { unsafe { let _ = SetWindowTextW(*e, &HSTRING::from(t)); } }
    }

    fn field(&self, i: usize) -> String {
        let mut b = [0u16; 64];
        let n = unsafe { GetWindowTextW(self.edits.get()[i], &mut b) };
        String::from_utf16_lossy(&b[..n as usize]).trim().to_string()
    }
    fn number(&self, i: usize, low: f64, high: f64) -> Option<f64> { self.field(i).replace(',', ".").parse::<f64>().ok().filter(|v| *v >= low && *v <= high) }

    fn act(&self, action: Action) {
        match action {
            Action::OpenSettings => return self.show_settings(true),
            Action::CloseSettings => return self.show_settings(false),
            Action::Daily => self.monthly.set(false),
            Action::Monthly => self.monthly.set(true),
            Action::Toggle(3) => { store::set_start_with_windows(!self.starts.get()); self.starts.set(store::starts_with_windows()); }
            Action::Toggle(i) => {
                self.change(|s| { let f = [&mut s.show_widget, &mut s.widget_on_top, &mut s.show_taskbar].into_iter().nth(i).unwrap(); *f = !*f; });
                self.apply_layout();
            }
            Action::InstallDriver => {
                if self.installing.replace(true) { return; }
                self.messages.borrow_mut()[2] = "Accept the Windows prompt. This can take a minute.".into();
                let (main, details) = (self.main.get().0 as isize, self.details.get().0 as isize);
                std::thread::spawn(move || {
                    let code = setup::run_elevated(w!("--setup-sensors"), details);
                    unsafe { let _ = PostMessageW(Some(HWND(main as _)), SETUP_DONE, WPARAM(code as usize), LPARAM(0)); }
                });
            }
            Action::SavePrice => { let m = self.save_price(); self.messages.borrow_mut()[0] = m.into(); }
            Action::SaveEstimates => { let m = self.save_estimates(); self.messages.borrow_mut()[1] = m.into(); }
        }
        self.redraw();
    }

    fn save_price(&self) -> &'static str {
        let currency = self.field(1);
        let price = if self.field(0).is_empty() { None } else {
            let Some(p) = self.number(0, 0.0, 100_000.0) else { return "Enter the price as a number." };
            if currency.is_empty() { return "Enter a currency too, such as $ or EUR."; }
            Some(p)
        };
        let saved = self.change(|s| { s.price = price; s.currency = if price.is_some() { currency } else { String::new() }; });
        if !saved { "Applied, but could not be saved to disk" } else if price.is_some() { "Saved" } else { "Price removed" }
    }

    fn save_estimates(&self) -> &'static str {
        let Some(psu) = self.number(2, 50.0, 100.0) else { return "Enter an efficiency from 50 to 100." };
        let (Some(board), Some(fans), Some(monitor)) = (self.number(3, 0.0, 500.0), self.number(4, 0.0, 500.0), self.number(5, 0.0, 500.0)) else { return "Enter watts from 0 to 500." };
        if self.change(|s| { s.psu_efficiency = psu; s.board_watts = board; s.fan_watts = fans; s.monitor_watts = monitor; }) { "Saved" } else { "Applied, but could not be saved to disk" }
    }

    /// Tab moves between controls, Enter and Space press them, Escape goes back.
    fn key(&self, key: u16) {
        #[derive(PartialEq, Clone, Copy)]
        enum Stop { Press(Action), Field(usize) }
        use Stop::*;
        let mut stops: Vec<Stop> = if self.in_settings.get() {
            vec![Press(Action::Toggle(0)), Press(Action::Toggle(1)), Press(Action::Toggle(2)), Press(Action::Toggle(3)), Press(Action::InstallDriver), Field(0), Field(1), Press(Action::SavePrice), Field(2), Field(3), Field(4), Field(5), Press(Action::SaveEstimates), Press(Action::CloseSettings)]
        } else { vec![Press(Action::Daily), Press(Action::Monthly), Press(Action::OpenSettings)] };
        if self.installed.get() || self.installing.get() { stops.retain(|s| *s != Press(Action::InstallDriver)); } // disabled
        let focused = unsafe { GetFocus() };
        let now = self.edits.get().iter().position(|e| *e == focused).map(Field).or(self.focus.get().map(Press));
        let at = now.and_then(|n| stops.iter().position(|s| *s == n));
        match VIRTUAL_KEY(key) {
            VK_TAB => {
                let back = unsafe { GetKeyState(VK_SHIFT.0 as i32) } < 0;
                let next = match at { None => if back { stops.len() - 1 } else { 0 }, Some(i) => (i + if back { stops.len() - 1 } else { 1 }) % stops.len() };
                let (action, target) = match stops[next] { Press(a) => (Some(a), self.details.get()), Field(i) => (None, self.edits.get()[i]) };
                self.focus.set(action);
                unsafe {
                    let _ = SetFocus(Some(target));
                    if action.is_none() { SendMessageW(target, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1))); }
                }
                self.redraw();
            }
            VK_RETURN | VK_SPACE => match now { Some(Press(a)) => self.act(a), Some(Field(i)) => self.act(if i < 2 { Action::SavePrice } else { Action::SaveEstimates }), None => {} },
            VK_ESCAPE => if self.in_settings.get() { self.show_settings(false) } else { self.hide_details() },
            _ => {}
        }
    }

    // -------------------------------------------------------- widget and taskbar readout

    fn apply_layout(&self) {
        let s = self.settings();
        unsafe {
            if s.show_widget {
                if self.widget.get() == NONE {
                    if let Ok(h) = CreateWindowExW(WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, w!("RigjouleWidget"), w!("Rigjoule widget"), WS_POPUP, 0, 0, 10, 10, None, None, None, None) {
                        self.widget.set(h);
                        self.place_widget();
                        self.draw_widget();
                        let _ = ShowWindow(h, SW_SHOWNA);
                    }
                }
                let _ = SetWindowPos(self.widget.get(), Some(if s.widget_on_top { HWND_TOPMOST } else { HWND_NOTOPMOST }), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            } else if self.widget.get() != NONE {
                let _ = DestroyWindow(self.widget.replace(NONE));
            }
        }
        self.maintain_taskbar();
    }

    fn place_widget(&self) {
        let h = self.widget.get();
        if h == NONE { return; }
        unsafe {
            let k = dpi_scale(h) as f64;
            let get = |i| GetSystemMetrics(i) as f64;
            let (vx, vy, vw, vh) = (get(SM_XVIRTUALSCREEN), get(SM_YVIRTUALSCREEN), get(SM_CXVIRTUALSCREEN), get(SM_CYVIRTUALSCREEN));
            let saved = self.settings().widget.map(|p| (p.0 * k, p.1 * k)).filter(|p| p.0 >= vx - 40.0 && p.1 >= vy && p.0 <= vx + vw - 60.0 && p.1 <= vy + vh - 60.0);
            let (x, y) = saved.unwrap_or_else(|| {
                let mut a = RECT::default();
                let _ = SystemParametersInfoW(SPI_GETWORKAREA, 0, Some(&mut a as *mut _ as _), Default::default());
                (a.right as f64 - (view::WIDGET.0 as f64 + 20.0) * k, a.top as f64 + 20.0 * k)
            });
            let _ = SetWindowPos(h, None, x as i32, y as i32, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
        }
    }

    fn draw_widget(&self) {
        let h = self.widget.get();
        if h != NONE { let s = self.sample(); unsafe { present(h, view::WIDGET, &self.canvas, |c| view::widget(c, s.as_deref())) } }
    }

    fn draw_bar(&self) {
        let h = self.bar.get();
        if h == NONE { return; }
        let s = self.sample();
        let mut light = 0u32;
        let mut size = 4u32;
        unsafe {
            use windows::Win32::System::Registry::*;
            let _ = RegGetValueW(HKEY_CURRENT_USER, w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"), w!("SystemUsesLightTheme"), RRF_RT_REG_DWORD, None, Some(&mut light as *mut _ as _), Some(&mut size));
            present(h, view::TASKBAR, &self.canvas, |c| view::taskbar(c, s.as_deref(), light == 1, self.hover.get()));
        }
    }

    /// Follows the taskbar as it moves or hides, and rebuilds the readout if Explorer restarts.
    /// Windows 11 has no supported way to add a taskbar item, so the readout is a separate window owned by
    /// the taskbar: ownership is what keeps it above the taskbar when the taskbar is clicked.
    fn maintain_taskbar(&self) {
        unsafe {
            let wanted = self.shared.settings.lock().unwrap().show_taskbar;
            let bar = if wanted { FindWindowW(w!("Shell_TrayWnd"), None).unwrap_or_default() } else { NONE };
            let h = self.bar.get();
            if h != NONE && (self.taskbar.get() != bar || !IsWindow(Some(h)).as_bool()) {
                self.bar.set(NONE);
                let _ = DestroyWindow(h);
            }
            if bar == NONE { return; }
            if self.bar.get() == NONE {
                let Ok(h) = CreateWindowExW(WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST, w!("RigjouleReadout"), w!("Rigjoule taskbar readout"), WS_POPUP, -10000, -10000, 10, 10, Some(bar), None, None, None) else { return };
                self.bar.set(h);
                self.taskbar.set(bar);
                self.draw_bar();
            }
            let h = self.bar.get();
            let show = !full_screen_over(bar);
            if IsWindowVisible(h).as_bool() != show { let _ = ShowWindow(h, if show { SW_SHOWNA } else { SW_HIDE }); }
            if !show { return; }
            let r = window_rect(bar);
            let k = dpi_scale(h);
            let left = FindWindowExW(Some(bar), None, w!("TrayNotifyWnd"), None).map(|n| window_rect(n).left).unwrap_or(r.right - 260);
            let (w, t) = ((view::TASKBAR.0 * k).round() as i32, (view::TASKBAR.1 * k).round() as i32);
            let (x, y) = (left - w - (6.0 * k) as i32, r.top + (r.bottom - r.top - t) / 2);
            let now = window_rect(h);
            if (now.left, now.top) != (x, y) { let _ = SetWindowPos(h, None, x, y, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE); }
        }
    }

    // -------------------------------------------------------- tray icon

    fn tray(&self, what: NOTIFY_ICON_MESSAGE) {
        let mut n = NOTIFYICONDATAW { cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32, hWnd: self.main.get(), uID: 1, uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP, uCallbackMessage: TRAY, ..Default::default() };
        let s = self.sample();
        let p = |id| s.as_ref().and_then(|s| s.percent(id)).map_or("--".into(), |v| format!("{v:.0}%"));
        let tip = s.as_ref().map_or("Rigjoule".to_string(), |s| format!("Rigjoule: {:.0} W total\nCPU {}, iGPU {}\nGPU {}\nRAM {}", s.total(), p(CPU), p(IGPU), p(GPU), s.memory));
        for (d, c) in n.szTip.iter_mut().zip(tip.encode_utf16().take(127)) { *d = c; }
        let text = s.as_ref().map_or("--".to_string(), |s| format!("{:.0}", s.total().min(999.0)));
        unsafe {
            if what != NIM_DELETE && *self.tray_text.borrow() != text {
                if let Ok(icon) = digits(&text, GetSystemMetrics(SM_CXSMICON)) {
                    let _ = DestroyIcon(self.tray_icon.replace(icon));
                    *self.tray_text.borrow_mut() = text;
                }
            }
            n.hIcon = self.tray_icon.get();
            // Explorer may not have been ready for the first try, so an update that fails adds the icon instead.
            if !Shell_NotifyIconW(what, &n).as_bool() && what == NIM_MODIFY { let _ = Shell_NotifyIconW(NIM_ADD, &n); }
        }
    }

    fn menu(&self) {
        let s = self.settings();
        unsafe {
            let Ok(m) = CreatePopupMenu() else { return };
            let tick = |on: bool| if on { MF_CHECKED } else { MF_UNCHECKED };
            let _ = AppendMenuW(m, MF_STRING, 1, w!("Open details"));
            let _ = SetMenuDefaultItem(m, 1, 0);
            let _ = AppendMenuW(m, MF_SEPARATOR, 0, None);
            let _ = AppendMenuW(m, tick(s.show_widget), 2, w!("Desktop widget"));
            let _ = AppendMenuW(m, tick(s.show_taskbar), 3, w!("Taskbar readout"));
            let _ = AppendMenuW(m, MF_SEPARATOR, 0, None);
            let _ = AppendMenuW(m, MF_STRING, 4, w!("Quit Rigjoule"));
            let mut p = POINT::default();
            let _ = GetCursorPos(&mut p);
            let _ = SetForegroundWindow(self.main.get()); // or the menu would not close on a click elsewhere
            let picked = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON, p.x, p.y, None, self.main.get(), None).0;
            let _ = DestroyMenu(m);
            match picked { 1 => self.show_details(), 2 => self.act(Action::Toggle(0)), 3 => self.act(Action::Toggle(2)), 4 => self.quit(), _ => {} }
        }
    }
}

/// True when a full-screen app covers the monitor the taskbar is on.
unsafe fn full_screen_over(taskbar: HWND) -> bool {
    let f = GetForegroundWindow();
    if f == NONE || f == taskbar { return false; }
    let mut b = [0u16; 64];
    let n = GetClassNameW(f, &mut b);
    let class = String::from_utf16_lossy(&b[..n as usize]);
    if ["Progman", "WorkerW", "Windows.UI.Core.CoreWindow"].contains(&class.as_str()) || class.starts_with("Shell_") || class.contains("XamlExplorerHost") { return false; }
    let m = MonitorFromWindow(f, MONITOR_DEFAULTTONEAREST);
    let mut i = MONITORINFO { cbSize: 40, ..Default::default() };
    if m != MonitorFromWindow(taskbar, MONITOR_DEFAULTTONEAREST) || !GetMonitorInfoW(m, &mut i).as_bool() { return false; }
    let r = window_rect(f);
    // A maximized window overhangs the screen by its border but stops at the taskbar, so compare all four edges.
    r.left <= i.rcMonitor.left && r.top <= i.rcMonitor.top && r.right >= i.rcMonitor.right && r.bottom >= i.rcMonitor.bottom
}

/// Tray icon with the current watts, in whole pixels: normal fonts blur when three digits share 16 pixels.
unsafe fn digits(text: &str, size: i32) -> windows::core::Result<HICON> {
    let s = Surface::new(size, size)?;
    let px = std::slice::from_raw_parts_mut(s.bits, (size * size) as usize);
    px.fill(0xFF2370CD);
    let unit = (size / 16).max(1);
    let (w, n) = (if text.len() > 2 { 4 } else { 6 }, text.len() as i32);
    let (mut x, y) = ((size - (n * (w + 1) - 1) * unit) / 2, (size - 9 * unit) / 2);
    for c in text.bytes() {
        // Seven segments, nine pixels tall. Bits: top, top right, bottom right, bottom, bottom left, top left, middle.
        let on = if c.is_ascii_digit() { [0x3F, 0x06, 0x5B, 0x4F, 0x66, 0x6D, 0x7D, 0x07, 0x7F, 0x6F][(c - b'0') as usize] } else { 0x40 };
        let stroke = if w > 4 { 2 } else { 1 };
        let r = w - stroke;
        for (i, (sx, sy, sw, sh)) in [(0, 0, w, 1), (r, 0, stroke, 5), (r, 4, stroke, 5), (0, 8, w, 1), (0, 4, stroke, 5), (0, 0, stroke, 5), (0, 4, w, 1)].into_iter().enumerate() {
            if on >> i & 1 == 0 { continue; }
            for py in y + sy * unit..y + (sy + sh) * unit { for qx in x + sx * unit..x + (sx + sw) * unit { if let Some(p) = px.get_mut((py * size + qx) as usize) { *p = 0xFFFFFFFF; } } }
        }
        x += (w + 1) * unit;
    }
    let color = CreateBitmap(size, size, 1, 32, Some(s.bits as _));
    let mask = CreateBitmap(size, size, 1, 1, Some(vec![0u8; ((size + 15) / 16 * 2 * size) as usize].as_ptr() as _));
    let icon = CreateIconIndirect(&ICONINFO { fIcon: TRUE, hbmColor: color, hbmMask: mask, ..Default::default() });
    let _ = DeleteObject(color.into());
    let _ = DeleteObject(mask.into());
    icon
}

// ------------------------------------------------------------ window procedures

unsafe extern "system" fn main_proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let Some(a) = app() else { return DefWindowProcW(h, m, wp, lp) };
    match m {
        NEW_SAMPLE => { if a.visible() && !a.installing.get() { a.installed.set(setup::installed()); } a.draw_bar(); a.draw_widget(); a.redraw(); a.tray(NIM_MODIFY); }
        SETUP_DONE => {
            a.installing.set(false);
            a.installed.set(setup::installed());
            a.messages.borrow_mut()[2] = setup::message(wp.0 as u32).into();
            a.focus.set(a.focus.get().filter(|f| *f != Action::InstallDriver));
            a.redraw();
        }
        SHOW => a.show_details(),
        QUIT => a.quit(),
        WM_TIMER => a.maintain_taskbar(),
        TRAY => match lp.0 as u32 { WM_LBUTTONUP => a.show_details(), WM_RBUTTONUP => a.menu(), _ => {} },
        WM_DISPLAYCHANGE => { if a.visible() { a.fit_screen(); } a.place_widget(); a.maintain_taskbar(); }
        WM_ENDSESSION => if wp.0 != 0 { a.shared.log.save() },
        _ if m == a.taskbar_created => { a.tray(NIM_ADD); a.maintain_taskbar(); }
        _ => return DefWindowProcW(h, m, wp, lp),
    }
    LRESULT(0)
}

unsafe extern "system" fn details_proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let Some(a) = app() else { return DefWindowProcW(h, m, wp, lp) };
    let spot = || { let (x, y) = point(lp); (x as f32 / a.scale.get(), y as f32 / a.scale.get()) };
    let under = |p: (f32, f32)| a.hits.borrow().iter().find(|t| t.0.has(p)).map(|t| t.1);
    match m {
        WM_PAINT => a.paint_details(),
        WM_ERASEBKGND => return LRESULT(1),
        WM_SIZE => if wp.0 as u32 == SIZE_MINIMIZED { a.hide_details() } else { a.redraw() },
        WM_CLOSE => a.hide_details(),
        WM_GETMINMAXINFO => {
            let k = dpi_scale(h);
            let i = &mut *(lp.0 as *mut MINMAXINFO);
            let mut mi = MONITORINFO { cbSize: 40, ..Default::default() };
            let _ = GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mut mi);
            i.ptMinTrackSize = POINT { x: ((900.0 * k) as i32).min(mi.rcWork.right - mi.rcWork.left), y: ((500.0 * k) as i32).min(mi.rcWork.bottom - mi.rcWork.top) };
        }
        WM_DPICHANGED => { let r = &*(lp.0 as *const RECT); let _ = SetWindowPos(h, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE); }
        WM_MOUSEMOVE => {
            if a.mouse.get().is_none() { let _ = TrackMouseEvent(&mut TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: h, dwHoverTime: 0 }); }
            let (now, before) = (spot(), a.mouse.get());
            a.mouse.set(Some(now));
            // Most movement changes nothing on screen, so only redraw over a chart or when a button lights up or goes dark.
            let chart = a.charts.borrow().iter().any(|c| c.has(now) || before.is_some_and(|b| c.has(b)));
            if chart || under(now) != before.and_then(under) { a.redraw(); }
        }
        WM_MOUSELEAVE => if let Some(p) = a.mouse.take() { if under(p).is_some() || a.charts.borrow().iter().any(|c| c.has(p)) { a.redraw(); } },
        WM_SETCURSOR if (lp.0 & 0xFFFF) as u32 == HTCLIENT && wp.0 == h.0 as usize => {
            let hand = a.mouse.get().and_then(under).is_some();
            if let Ok(c) = LoadCursorW(None, if hand { IDC_HAND } else { IDC_ARROW }) { SetCursor(Some(c)); }
            return LRESULT(1);
        }
        WM_LBUTTONDOWN => { let _ = SetFocus(Some(h)); a.focus.set(None); a.redraw(); }
        WM_LBUTTONUP => if let Some(t) = under(spot()) { a.act(t) },
        WM_KEYDOWN => a.key(wp.0 as u16),
        WM_CTLCOLOREDIT => {
            let dc = HDC(wp.0 as _);
            SetTextColor(dc, COLORREF(0xEFEFEF));
            SetBkColor(dc, COLORREF(0x262626));
            return LRESULT(a.field_brush.0 as isize);
        }
        _ => return DefWindowProcW(h, m, wp, lp),
    }
    LRESULT(0)
}

/// The whole widget acts as a title bar, so Windows does the dragging.
unsafe extern "system" fn widget_proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let Some(a) = app() else { return DefWindowProcW(h, m, wp, lp) };
    match m {
        WM_NCHITTEST => return LRESULT(HTCAPTION as isize),
        WM_NCLBUTTONDBLCLK => a.show_details(),
        WM_NCRBUTTONUP => a.menu(),
        WM_NCRBUTTONDOWN => {}
        WM_EXITSIZEMOVE => {
            let (r, k) = (window_rect(h), dpi_scale(h) as f64);
            a.change(|s| s.widget = Some((r.left as f64 / k, r.top as f64 / k)));
        }
        WM_DPICHANGED => a.draw_widget(),
        _ => return DefWindowProcW(h, m, wp, lp),
    }
    LRESULT(0)
}

unsafe extern "system" fn bar_proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let Some(a) = app() else { return DefWindowProcW(h, m, wp, lp) };
    match m {
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_LBUTTONUP => a.show_details(),
        WM_RBUTTONUP => a.menu(),
        WM_MOUSEMOVE => if !a.hover.replace(true) {
            let _ = TrackMouseEvent(&mut TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: h, dwHoverTime: 0 });
            a.draw_bar();
        },
        WM_MOUSELEAVE => { a.hover.set(false); a.draw_bar(); }
        WM_DPICHANGED => a.draw_bar(),
        _ => return DefWindowProcW(h, m, wp, lp),
    }
    LRESULT(0)
}
