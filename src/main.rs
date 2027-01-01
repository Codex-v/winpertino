#![windows_subsystem = "windows"]
//! macOS-style dock and menu bar. `desktop_custom.exe` runs it, `--quit` stops it.
mod bar;
mod dock;
mod drop;
mod fx;
mod gfx;
mod layout;
mod menu;
mod net;
mod panel;
mod preview;
mod switcher;
mod sys;
mod tip;
mod tray;

use bar::Bar;
use dock::Dock;
use gfx::Gfx;
use panel::Panel;
use preview::Preview;
use switcher::Switcher;
use tip::Tip;
use tray::{Tray, WM_TRAY};
use std::{cell::{Cell, OnceCell}, path::PathBuf, process::{Command, exit}, time::{Duration, Instant}};
use windows::{Win32::{Foundation::*, Graphics::DirectComposition::DCompositionWaitForCompositorClock, System::{LibraryLoader::GetModuleHandleW, Threading::{CreateMutexW, GetCurrentProcess, TerminateProcess}},
    UI::{Accessibility::*, Controls::{WM_MOUSEHOVER, WM_MOUSELEAVE}, HiDpi::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*}}, core::*};

const TICK: usize = 1; // clock, CPU, volume
const SOON: usize = 2; // window list changed
const HOVER: usize = 3; // watch for the cursor leaving
const MENU: usize = 4; // a menu is open: has the cursor moved on to the next title?
const RESTART: i32 = 75; // exit code asking the supervisor for a fresh start
const DOCK: PCWSTR = w!("desktop_custom_dock");
const BAR: PCWSTR = w!("desktop_custom_bar");
const EDGE: PCWSTR = w!("desktop_custom_edge");

/// One monitor: its own bar, and a sliver along the bottom that calls the dock over.
struct Screen { rect: RECT, bar: Bar, edge: HWND, full: Cell<bool> }

struct App { g: Gfx, dock: Dock, screens: Vec<Screen>, dock_on: Cell<usize>, tray: Tray, panel: Panel, tip: Tip, preview: Preview, switcher: Switcher, menus: menu::Menus, next: Cell<Option<usize>>, menu_closed: Cell<Option<(usize, Instant)>>, rested: Cell<(Option<usize>, Option<Instant>)>, shell_hook: u32, cpu: sys::Cpu, moves: Cell<(isize, HWINEVENTHOOK)>, big: Cell<bool>, stand_in: HWND, pending: Cell<bool>, windows_taskbar: Cell<bool>, app: Cell<(isize, String, String)>, created: u32 }
thread_local!(static APP: OnceCell<App> = const { OnceCell::new() });

fn home() -> PathBuf {
    std::env::current_exe().ok().and_then(|p| p.parent().map(Into::into)).unwrap_or_default()
}

/// pins.txt: one `target | key` per line; the key defaults to the target's file name.
fn pins() -> Vec<(String, String)> {
    let text = std::fs::read_to_string(home().join("pins.txt")).unwrap_or_else(|_| "C:\\Windows\\explorer.exe".into());
    text.trim_start_matches('\u{feff}').lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).map(|l| match l.split_once('|') {
        Some((t, k)) => (t.trim().into(), k.trim().to_lowercase()),
        None => (l.into(), sys::key_of(l)),
    }).collect()
}

/// Rewrite pins.txt, keeping its comments.
fn save_pins(pins: &[(String, String)]) {
    let file = home().join("pins.txt");
    let old = std::fs::read_to_string(&file).unwrap_or_default();
    let notes = old.trim_start_matches('\u{feff}').lines().filter(|l| l.trim_start().starts_with('#')).map(|l| format!("{l}\n"));
    let text: String = notes.chain(pins.iter().map(|(t, k)| format!("{t} | {k}\n"))).collect();
    if let Err(e) = std::fs::write(&file, text) { eprintln!("pins not saved: {e}"); }
}

impl App {
    fn quit(&self, code: i32) -> ! {
        unsafe { let _ = DestroyWindow(self.stand_in); } // or it would catch the next request instead of Explorer
        for s in &self.screens { sys::unreserve(s.bar.hwnd); }
        sys::taskbar(true);
        menu::restore_all();
        unsafe { let _ = TerminateProcess(GetCurrentProcess(), code as u32); } // a normal exit can crash releasing COM objects
        exit(code)
    }
    /// A drawing failure means the graphics device is gone (driver update, sleep): start fresh.
    fn check<T>(&self, r: Result<T>) -> T {
        r.unwrap_or_else(|_| self.quit(RESTART))
    }

    fn refresh(&self) {
        let wins = sys::windows();
        for w in &wins { fx::note(w.hwnd); }
        fx::prune();
        self.check(self.dock.refresh(&self.g, &wins));
        self.dock.clickable();
        self.sync();
    }

    /// Title, full-screen hiding, and keeping the Windows taskbar away.
    fn sync(&self) {
        for (n, s) in self.screens.iter().enumerate() {
            let (full, max) = sys::coverage(s.rect);
            if s.full.replace(full) != full {
                unsafe { let _ = ShowWindow(s.bar.hwnd, if full { SW_HIDE } else { SW_SHOWNOACTIVATE }); }
            }
            if n == self.dock_on.get() { self.dock.covered.set(full || max); }
        }
        sys::taskbar(self.windows_taskbar.get());
        let fg = unsafe { GetForegroundWindow() };
        self.dock.seen(fg);
        self.watch(fg);
        let (mut seen, mut name, mut target) = self.app.take();
        let fg = match unsafe { GetAncestor(fg, GA_ROOTOWNER) } { o if o.is_invalid() => fg, o => o }; // a dialog belongs to its app
        if fg != self.dock.hwnd && !self.screens.iter().any(|s| s.bar.hwnd == fg) && fg != self.panel.hwnd && seen != fg.0 as isize {
            let found = sys::windows().into_iter().find(|w| w.hwnd == fg);
            // A window still starting up isn't recognised yet, so only remember a definite answer.
            seen = if found.is_some() || sys::is_desktop(fg) { fg.0 as isize } else { 0 };
            (name, target) = found.map_or(("Desktop".into(), String::new()), |w| (sys::app_name(&w.target), w.target));
        }
        let desktop = name == "Desktop";
        let menus = self.menus.look(if desktop { HWND::default() } else { HWND(seen as _) }, &name, &target);
        let title = if desktop || !menus.is_empty() { String::new() } else { sys::text_of(HWND(seen as _)) };
        for s in self.screens.iter().filter(|s| !s.full.get()) { self.check(s.bar.update(&self.g, &name, &target, &title, &menus, &self.tray)); }
        self.app.set((seen, name, target));
    }

    /// Open a menu from the bar; sliding along to another title opens that one instead.
    fn bar_menu(&self, s: &Screen, n: usize) {
        if s.bar.open.get().is_some() || self.menu_closed.take().is_some_and(|(was, t)| was == n && t.elapsed() < Duration::from_millis(400)) { return; } // the click that closed it
        self.tip.hide();
        let mut go = Some(n);
        unsafe { SetTimer(Some(s.bar.hwnd), MENU, 30, None); }
        while let Some(n) = go {
            s.bar.open.set(Some(n));
            self.sync();
            self.next.set(None);
            self.menus.open(n, s.bar.hwnd, POINT { x: s.rect.left + s.bar.title_x(n) as i32, y: s.rect.top + bar::H as i32 });
            go = self.next.take();
            self.menu_closed.set(Some((n, Instant::now())));
        }
        unsafe { let _ = KillTimer(Some(s.bar.hwnd), MENU); }
        s.bar.open.set(None);
    }

    /// Follow size changes of the front app only; listening to every window would be far too noisy.
    fn watch(&self, fg: HWND) {
        let (seen, hook) = self.moves.get();
        if seen == fg.0 as isize { return; }
        unsafe {
            if !hook.is_invalid() { let _ = UnhookWinEvent(hook); }
            let mut pid = 0;
            GetWindowThreadProcessId(fg, Some(&mut pid));
            let hook = if pid == 0 { Default::default() } else {
                SetWinEventHook(EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_LOCATIONCHANGE, None, Some(on_event), pid, 0, WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS)
            };
            self.moves.set((fg.0 as isize, hook));
        }
        self.big.set(sys::is_big(fg));
    }

    /// Bring the dock to another monitor.
    fn move_dock(&self, to: usize) {
        if self.dock_on.replace(to) == to { return; }
        for (n, s) in self.screens.iter().enumerate() {
            unsafe { let _ = ShowWindow(s.edge, if n == to { SW_HIDE } else { SW_SHOWNOACTIVATE }); }
        }
        self.sync();
        self.check(self.dock.move_to(&self.g, self.screens[to].rect));
        self.track(None);
    }

    /// The app's windows by name, like a Mac dock menu. `list_only` leaves out the dock's own options.
    fn dock_menu(&self, list_only: bool) {
        const FIRST: usize = 100; // menu ids of the windows start here
        let (name, wins) = self.dock.target().unwrap_or_default();
        let front = unsafe { GetForegroundWindow() };
        let titles: Vec<String> = wins.iter().map(|(h, here)| {
            let t = sys::text_of(*h);
            let short: String = t.chars().take(60).collect();
            let mark = if *h == front { "\u{2713}  " } else if unsafe { IsIconic(*h) }.as_bool() { "\u{2013}  " } else { "      " };
            format!("{mark}{}{}{}", short.replace('&', "&&"), if short.len() < t.len() { "\u{2026}" } else { "" }, if *here { "" } else { "   (other desktop)" })
        }).collect();
        let many = wins.len() > 1;
        let mut m: Vec<(usize, &str)> = titles.iter().enumerate().map(|(n, t)| (FIRST + n, t.as_str())).collect();
        if !name.is_empty() {
            if !m.is_empty() { m.push((0, "")); }
            m.push((1, if wins.is_empty() { "Open" } else { "New Window" }));
            if !wins.is_empty() {
                m.push((7, if many { "Minimize All" } else { "Minimize" }));
                m.push((2, if many { "Close All" } else { "Close" }));
            }
        }
        if let (false, Some((pinned, left, right))) = (list_only, self.dock.pin_state()) {
            m.push((0, ""));
            m.push((8, if pinned { "Remove from Dock" } else { "Keep in Dock" }));
            if left { m.push((9, "Move Left")); }
            if right { m.push((10, "Move Right")); }
        }
        if !list_only {
            if !m.is_empty() { m.push((0, "")); }
            m.push((3, "Edit Dock Apps"));
            m.push((4, "Reload Dock"));
            m.push((5, if self.windows_taskbar.get() { "Hide Windows Taskbar" } else { "Show Windows Taskbar" }));
            m.push((0, ""));
            m.push((6, "Quit Dock"));
        }
        match sys::menu(self.dock.hwnd, self.dock.above_icon(), &m) {
            1 => { self.dock.click(true); }
            2 => for (w, _) in wins { unsafe { let _ = PostMessageW(Some(w), WM_CLOSE, WPARAM(0), LPARAM(0)); } },
            3 => sys::launch(&home().join("pins.txt").to_string_lossy()),
            4 => self.quit(RESTART),
            5 => { self.windows_taskbar.set(!self.windows_taskbar.get()); self.sync(); }
            6 => self.quit(0),
            7 => for (w, here) in wins { if here { unsafe { let _ = ShowWindowAsync(w, SW_MINIMIZE); } } },
            n @ 8..=10 => {
                let pins = self.check(self.dock.repin(&self.g, [0, -1, 1][n - 8]));
                save_pins(&pins);
                self.refresh();
            }
            n => if let Some((w, _)) = n.checked_sub(FIRST).and_then(|n| wins.get(n)) { sys::focus(*w); }
        }
    }

    fn message(&self, hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> Option<LRESULT> {
        if hwnd == self.stand_in { return self.tray.message(msg, w, l); }
        if hwnd == self.switcher.hwnd { return self.check(self.switcher.message(&self.g, &self.dock, msg, w, l)); }
        if hwnd == self.panel.hwnd { return self.check(self.panel.message(&self.g, msg, w, l)); }
        let (x, y) = ((l.0 as i16) as f32, ((l.0 >> 16) as i16) as f32);
        if let Some(n) = self.screens.iter().position(|s| s.edge == hwnd) {
            if msg == WM_MOUSEMOVE { self.move_dock(n); }
            return None;
        }
        if hwnd == self.preview.hwnd {
            match msg {
                WM_MOUSEMOVE => self.check(self.preview.hover(&self.g, x, y)),
                WM_LBUTTONUP | WM_MBUTTONUP => self.preview.click(x, y, msg == WM_MBUTTONUP),
                WM_MOUSEACTIVATE => return Some(LRESULT(MA_NOACTIVATE as isize)),
                _ => return None,
            }
            return Some(LRESULT(0));
        }
        let on_dock = hwnd == self.dock.hwnd;
        let screen = self.screens.iter().find(|s| s.bar.hwnd == hwnd);
        if msg == self.shell_hook {
            const FLASH: usize = 0x8006; // HSHELL_FLASH
            let h = HWND(l.0 as _);
            if w.0 == FLASH && h != unsafe { GetForegroundWindow() } {
                let full = self.screens[self.dock_on.get()].full.get();
                self.check(self.dock.alert(&self.g, h, !full));
            }
            return Some(LRESULT(0));
        }
        match msg {
            WM_MOUSEMOVE if screen.is_some() => unsafe {
                let mut e = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_HOVER | TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 350 };
                let _ = TrackMouseEvent(&mut e);
                self.tip.hide();
            },
            WM_MOUSEHOVER => if let Some(s) = screen {
                if let Some((text, mid)) = s.bar.describe(x, &self.tray) {
                    self.check(self.tip.show(&self.g, &text, s.rect.left + mid as i32, s.rect.top + bar::H as i32 + 5, s.rect));
                }
            },
            WM_MOUSELEAVE if screen.is_some() => self.tip.hide(),
            WM_SYSKEYDOWN => {} // no Alt+F4 on the dock or bar
            WM_TIMER if w.0 == TICK => {
                // Catches a display change that arrived while we were starting.
                if !self.screens.iter().map(|s| s.rect).eq(sys::monitors()) { self.quit(RESTART); }
                let (load, volume) = (self.cpu.sample(), sys::volume());
                for s in &self.screens { s.bar.tick(load, volume); } self.tray.prune(); self.tray.raise(); self.check(self.panel.tick(&self.g)); self.sync(); }
            WM_TIMER if w.0 == SOON => { unsafe { let _ = KillTimer(Some(hwnd), SOON); } self.pending.set(false); self.refresh(); }
            WM_TIMER if w.0 == MENU => if let Some(s) = screen {
                let p = sys::cursor();
                let over = (p.y >= s.rect.top && p.y < s.rect.top + bar::H as i32).then(|| s.bar.title_at((p.x - s.rect.left) as f32)).flatten();
                if over.is_some() && over != s.bar.open.get() && self.next.get().is_none() {
                    self.next.set(over);
                    unsafe { let _ = EndMenu(); }
                }
            },
            WM_TIMER if w.0 == HOVER => self.track(None),
            WM_MOUSEMOVE if on_dock => { self.dock.dragging.set(false); self.track(Some((x, y))); } // no mouse messages during a drag, so it is over
            WM_LBUTTONUP if on_dock => if { self.close_preview(); self.dock.click(false) } { self.dock_menu(true); },
            WM_MBUTTONUP if on_dock => { self.dock.click(true); }
            WM_RBUTTONUP if on_dock => { self.close_preview(); self.dock_menu(false); }
            WM_LBUTTONDOWN | WM_LBUTTONUP | WM_LBUTTONDBLCLK | WM_RBUTTONDOWN | WM_RBUTTONUP | WM_MBUTTONDOWN | WM_MBUTTONUP => { self.tip.hide(); if let Some(s) = screen { match s.bar.title_at(x) { Some(n) if msg == WM_LBUTTONUP => self.bar_menu(s, n), _ => s.bar.mouse(x, msg, &self.tray) } } self.sync(); }
            WM_TRAY => self.sync(),
            bar::WM_PANEL => if let Some(s) = screen { self.check(self.panel.toggle(&self.g, s.rect)); },
            WM_MOUSEWHEEL => if let Some(s) = screen {
                let mut r = RECT::default(); // wheel positions are in screen coordinates
                unsafe { let _ = GetWindowRect(hwnd, &mut r); }
                s.bar.wheel(x - r.left as f32, (w.0 >> 16) as i16 > 0);
                self.sync();
            },
            WM_MOUSEACTIVATE => return Some(LRESULT(MA_NOACTIVATE as isize)),
            WM_DISPLAYCHANGE => self.quit(RESTART),
            WM_CLOSE => self.quit(0),
            WM_ENDSESSION if w.0 != 0 => self.quit(0),
            m if m == self.created => if self.tray.explorer_restarted() { self.quit(RESTART) }, // otherwise it was our own request
            _ => return None,
        }
        Some(LRESULT(0))
    }

    fn close_preview(&self) {
        self.preview.hide();
        self.dock.previewing.set(false);
        self.rested.set((self.dock.under(), None)); // not again until the cursor moves to another icon
    }

    /// Open previews once the cursor rests on an icon. Returns true while they should keep the dock out.
    fn preview_step(&self, over: bool) -> bool {
        if self.dock.dragging.get() { self.spring(over); return false; }
        let p = sys::cursor();
        let open = self.preview.visible();
        if !over {
            if self.preview.holds(p) { return true; }
            if open { self.close_preview(); }
            self.rested.set((None, None));
            return false;
        }
        let icon = self.dock.under();
        let (was, since) = self.rested.get();
        if icon != was { self.rested.set((icon, Some(Instant::now()))); }
        let ready = if icon != was { open } else { since.is_some_and(|s| s.elapsed() > Duration::from_millis(450)) };
        if ready {
            self.rested.set((icon, None));
            let wins = self.dock.target().map_or(vec![], |t| t.1);
            if let Some(at) = self.dock.above_icon() {
                let at = POINT { x: at.x, y: self.screens[self.dock_on.get()].rect.bottom - dock::REACH_UP };
                self.check(self.preview.show(&self.g, &wins, at, self.screens[self.dock_on.get()].rect));
            }
            self.dock.previewing.set(!wins.is_empty());
            self.check(self.dock.place(&self.g));
        }
        open
    }

    fn track(&self, at: Option<(f32, f32)>) {
        let (x, y) = at.unwrap_or_else(|| unsafe {
            let (p, mut r) = (sys::cursor(), RECT::default());
            let _ = GetWindowRect(self.dock.hwnd, &mut r);
            ((p.x - r.left) as f32, (p.y - r.top) as f32)
        });
        let over = self.dock.point(x, y);
        let near = self.preview_step(over) || self.dock.called(y, over);
        let was = (self.dock.hover.replace(over), self.dock.near.replace(near));
        if was != (over, near) {
            unsafe { if over || near { SetTimer(Some(self.dock.hwnd), HOVER, 50, None); } else { let _ = KillTimer(Some(self.dock.hwnd), HOVER); } }
            self.dock.clickable();
        }
        if over { self.check(self.dock.place(&self.g)); }
    }
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    APP.with(|a| a.get().and_then(|a| a.message(hwnd, msg, w, l))).unwrap_or_else(|| unsafe { DefWindowProcW(hwnd, msg, w, l) })
}

unsafe extern "system" fn on_event(_: HWINEVENTHOOK, event: u32, hwnd: HWND, object: i32, child: i32, _: u32, _: u32) {
    if object != OBJID_WINDOW.0 || child != 0 { return; }
    APP.with(|a| {
        let Some(a) = a.get() else { return };
        if event == EVENT_OBJECT_NAMECHANGE {
            if hwnd == unsafe { GetForegroundWindow() } { a.sync(); }
        } else if event == EVENT_OBJECT_LOCATIONCHANGE {
            if hwnd == unsafe { GetForegroundWindow() } {
                fx::note(hwnd);
                let big = sys::is_big(hwnd);
                if a.big.replace(big) != big { a.sync(); }
            }
        } else {
            if event == EVENT_SYSTEM_FOREGROUND { a.switcher.seen(hwnd); a.sync(); } // the bar's title shouldn't wait
            if !a.pending.replace(true) { unsafe { SetTimer(Some(a.dock.hwnd), SOON, 80, None); } } // bundle bursts into one refresh
        }
    });
}

fn run() -> Result<()> {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        sys::dark_menus();
        let g = Gfx::new()?;
        let inst: HINSTANCE = GetModuleHandleW(None)?.into();
        // ponytail: sizes assume 100% scale; multiply by each monitor's DPI if that changes
        let rects = sys::monitors();
        let main = *rects.first().ok_or(E_FAIL)?;
        let window = |cls: PCWSTR, x: i32, y: i32, w: i32, h: i32| {
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(proc), hInstance: inst, lpszClassName: cls, style: CS_DBLCLKS, hCursor: LoadCursorW(None, IDC_ARROW)?, ..Default::default() });
            CreateWindowExW(WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP, cls, w!("desktop_custom"), WS_POPUP,
                x, y, w, h, None, None, Some(inst), None)
        };
        let mut screens = vec![];
        for rect in &rects {
            let w = rect.right - rect.left;
            let bar = window(BAR, rect.left, rect.top, w, bar::H as i32)?;
            // Must come before the stand-in: once that exists, it receives this request and Explorer never sees it.
            sys::reserve_top(bar, *rect, bar::H as i32);
            screens.push(Screen { rect: *rect, bar: Bar::new(&g, bar, w as f32)?, edge: window(EDGE, rect.left, rect.bottom - 1, w, 1)?, full: Cell::new(false) });
        }
        let (bh, width) = (screens[0].bar.hwnd, main.right - main.left);
        let dh = window(DOCK, main.left, main.bottom - dock::H as i32, width, dock::H as i32)?;
        let stand_in = window(w!("Shell_TrayWnd"), 0, 0, width, 0)?;
        let ph = window(w!("desktop_custom_panel"), 0, 0, panel::W as i32, 300)?;
        let tw = window(w!("desktop_custom_tip"), 0, 0, 10, 10)?;
        SetWindowLongPtrW(tw, GWL_EXSTYLE, GetWindowLongPtrW(tw, GWL_EXSTYLE) | WS_EX_TRANSPARENT.0 as isize);
        let vw = window(w!("desktop_custom_preview"), 0, 0, 10, 10)?;
        let sw = window(w!("desktop_custom_switcher"), 0, 0, 10, 10)?;
        let app = App { menus: menu::Menus::new(home().join("menus_in_window.txt")), next: Cell::new(None), menu_closed: Cell::new(None), switcher: Switcher::new(&g, sw)?, preview: Preview::new(&g, vw)?, rested: Cell::new((None, None)), tip: Tip::new(&g, tw)?, shell_hook: RegisterWindowMessageW(w!("SHELLHOOK")), cpu: Default::default(), moves: Default::default(), big: Cell::new(false), panel: Panel::new(&g, ph)?, tray: Tray::new(stand_in, bh, home().join("tray_hidden.txt")), stand_in, dock: Dock::new(&g, dh, width as f32, &pins())?, screens, dock_on: Cell::new(0), g, pending: Cell::new(false),
            windows_taskbar: Cell::new(false), app: Default::default(), created: RegisterWindowMessageW(w!("TaskbarCreated")) };
        APP.with(|a| { let _ = a.set(app); });
        APP.with(|a| {
            let a = a.get().unwrap();
            sys::taskbar(false);
            fx::start();
            let _ = ShowWindow(dh, SW_SHOWNOACTIVATE);
            for (n, s) in a.screens.iter().enumerate() {
                let _ = ShowWindow(s.bar.hwnd, SW_SHOWNOACTIVATE);
                if n > 0 { let _ = ShowWindow(s.edge, SW_SHOWNOACTIVATE); }
                s.bar.tick(0, sys::volume());
            }
            a.refresh();
            a.tray.start();
            a.switcher.start();
            if let Err(e) = drop::listen(a) { eprintln!("no file drops: {e}"); }
            net::watch();
            let _ = RegisterShellHookWindow(dh);
            SetTimer(Some(bh), TICK, 1000, None);
            for (from, to) in [(EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND), (EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MINIMIZEEND),
                (EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE), (EVENT_OBJECT_NAMECHANGE, EVENT_OBJECT_NAMECHANGE), (EVENT_OBJECT_CLOAKED, EVENT_OBJECT_UNCLOAKED)] {
                SetWinEventHook(from, to, None, Some(on_event), 0, 0, WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS);
            }
            let (mut m, mut last) = (MSG::default(), None::<Instant>);
            loop {
                while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() { DispatchMessageW(&m); }
                if a.dock.busy() {
                    let now = Instant::now();
                    let dt = last.replace(now).map_or(1.0 / 60.0, |l| (now - l).as_secs_f32().min(0.05));
                    a.check(a.dock.step(&a.g, dt));
                    DCompositionWaitForCompositorClock(None, 50);
                } else {
                    last = None;
                    let _ = WaitMessage();
                }
            }
        })
    }
}

/// Runs the dock as a child so a crash always brings the Windows taskbar back.
fn supervise() -> Result<()> {
    unsafe {
        let _mutex = CreateMutexW(None, true, w!("desktop_custom_supervisor"))?;
        if GetLastError() == ERROR_ALREADY_EXISTS { return Ok(()); }
        let exe = std::env::current_exe().map_err(|_| Error::from(E_FAIL))?;
        let mut quick = 0; // runs that ended almost at once
        let mut crashes = 0;
        loop {
            let began = Instant::now();
            let mut dock = Command::new(&exe);
            if crashes >= 2 { dock.env("DC_NO_FX", "1"); } // perhaps the window animation is at fault
            let code = dock.arg("--run").status().ok().and_then(|s| s.code());
            sys::taskbar(true);
            if code == Some(0) { break; }
            if code != Some(RESTART) { crashes += 1; }
            quick = if began.elapsed() < Duration::from_secs(5) { quick + 1 } else { 0 };
            // Let Explorer or the display settle. Never give up, but back off if it keeps failing.
            std::thread::sleep(Duration::from_secs(if quick < 4 { 1 } else { 30 }));
        }
        Ok(())
    }
}

fn main() -> Result<()> {
    match std::env::args().nth(1).as_deref() {
        Some("--run") => run(),
        Some("--quit") => unsafe {
            if let Ok(h) = FindWindowW(DOCK, None) { PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0))?; } else { menu::restore_all(); }
            Ok(())
        },
        _ => supervise(),
    }
}
