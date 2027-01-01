//! Alt+Tab as on a Mac: one icon per app, most recently used first. Alt+` goes through the front app's windows,
//! Win+Shift+D lists the dock as a menu.
//!
//! Explorer owns the Alt+Tab hotkey (RegisterHotKey fails with 1409), so a keyboard hook takes the key first. The hook
//! has its own thread and only decides and posts; if we die Windows removes it, and it is never called while an admin
//! window is in front, so in both cases Windows' own Alt+Tab answers. The other keys are ordinary hotkeys.
use crate::{dock::Dock, gfx::*, sys};
use std::{cell::{Cell, RefCell}, sync::{atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering::SeqCst}, mpsc}, time::{Duration, Instant}};
use windows::{Foundation::TimeSpan, UI::Composition::{Desktop::DesktopWindowTarget, *},
    Win32::{Foundation::*, Graphics::{Direct2D::{Common::*, *}, Gdi::*}, System::Threading::*, UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*}}, core::*};
use windows_numerics::{Vector2, Vector3};

const WM_KEY: u32 = WM_APP + 40; // hook thread to UI thread; wParam is one of these:
const NEXT: usize = 0;
const BACK: usize = 1;
const COMMIT: usize = 2;
const CANCEL: usize = 3;
const QUIT: usize = 4;
const HIDE: usize = 5;
const WM_MASK: u32 = WM_APP + 41; // to the hook thread itself
const WM_REHOOK: u32 = WM_APP + 42;
const WATCH: usize = 1; // timer, only while Alt+Tab is going on
const DELAY: Duration = Duration::from_millis(110); // a quicker tap switches without showing the panel
const MASK: u16 = 0xE8; // a key code nothing uses
const LATE: u32 = 500; // ms without an answer from the UI thread before Windows gets Alt+Tab back

const PAD: f32 = 20.0;
const TILE: f32 = 116.0;
const LABEL: f32 = 34.0;
const LEAST: f32 = 260.0; // room for a name when few apps run

static OPEN: AtomicBool = AtomicBool::new(false); // the hook is taking keys
static WAITING: AtomicU32 = AtomicU32::new(0); // when the oldest unanswered key was posted
static UI: AtomicIsize = AtomicIsize::new(0);

/// A running app. `wins` as in the dock: each window, and whether it is on this virtual desktop.
pub struct Entry { pub name: String, pub target: String, pub icon: Option<CompositionBrush>, pub wins: Vec<(HWND, bool)> }

// ---- Keys: which to take, and what they mean ----

#[derive(Clone, Copy, Default)]
struct Mods { alt: bool, ctrl: bool, shift: bool, win: bool }

/// `held` marks keys whose press we took, so the release is taken too.
struct Keys { open: bool, held: [bool; 256] }

impl Keys {
    /// Returns whether to keep the key from everyone else, and what to tell the UI thread.
    fn key(&mut self, vk: u16, down: bool, m: Mods, late: bool) -> (bool, Option<usize>) {
        let (n, k) = (vk as usize & 255, VIRTUAL_KEY(vk));
        if !down {
            if self.open && matches!(k, VK_MENU | VK_LMENU | VK_RMENU) { self.open = false; return (false, Some(COMMIT)); }
            return (std::mem::take(&mut self.held[n]), None);
        }
        if self.open && !m.alt { // Alt went up unseen, e.g. on the lock screen
            self.open = false;
            return (false, Some(CANCEL));
        }
        if !self.open {
            if self.held[n] && m.alt { return (true, None); } // still repeating, e.g. Esc: Alt+Esc means something to Windows
            self.held[n] = false;
            if k != VK_TAB || !m.alt || m.ctrl || m.win || late { return (false, None); } // Ctrl+Alt is also AltGr
            self.open = true;
        }
        let modifier = matches!(k, VK_SHIFT | VK_CONTROL | VK_MENU | VK_CAPITAL | VK_LWIN | VK_RWIN | VK_SNAPSHOT) || (0xA0..=0xB7).contains(&vk); // and media keys
        if modifier || m.win { return (false, None); }
        self.held[n] = true;
        // Anything else is taken but ignored: Alt+F4 now would close the wrong thing.
        (true, match k {
            VK_TAB => Some(if m.shift { BACK } else { NEXT }),
            VK_RIGHT | VK_DOWN => Some(NEXT),
            VK_LEFT | VK_UP | VK_OEM_3 => Some(BACK),
            VK_RETURN | VK_SPACE => { self.open = false; Some(COMMIT) }
            VK_ESCAPE => { self.open = false; Some(CANCEL) }
            VK_Q => Some(QUIT),
            VK_H => Some(HIDE),
            _ => None,
        })
    }
}

fn down(k: VIRTUAL_KEY) -> bool { unsafe { GetAsyncKeyState(k.0 as i32) < 0 } }

unsafe extern "system" fn hook(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    thread_local!(static KEYS: RefCell<Keys> = const { RefCell::new(Keys { open: false, held: [false; 256] }) });
    unsafe {
        let e = &*(l.0 as *const KBDLLHOOKSTRUCT);
        if code == HC_ACTION as i32 && e.vkCode != MASK as u32 {
            let took = KEYS.with(|k| {
                let Ok(mut k) = k.try_borrow_mut() else { return false };
                let was = OPEN.load(SeqCst);
                k.open = was;
                let press = e.flags.0 & LLKHF_UP.0 == 0;
                let m = if press && (was || e.vkCode == VK_TAB.0 as u32) {
                    Mods { alt: e.flags.contains(LLKHF_ALTDOWN) || down(VK_MENU), ctrl: down(VK_CONTROL), shift: down(VK_SHIFT), win: down(VK_LWIN) || down(VK_RWIN) }
                } else { Mods { alt: e.flags.contains(LLKHF_ALTDOWN), ..Default::default() } };
                let asked = WAITING.load(SeqCst);
                let (take, tell) = k.key(e.vkCode as u16, press, m, asked != 0 && e.time.wrapping_sub(asked) > LATE);
                if k.open != was { OPEN.store(k.open, SeqCst); }
                if let Some(t) = tell {
                    let _ = WAITING.compare_exchange(0, e.time.max(1), SeqCst, SeqCst);
                    let _ = PostMessageW(Some(HWND(UI.load(SeqCst) as _)), WM_KEY, WPARAM(t), LPARAM(0));
                }
                if take && press { let _ = PostThreadMessageW(GetCurrentThreadId(), WM_MASK, WPARAM(0), LPARAM(0)); }
                take
            });
            if took { return LRESULT(1); }
        }
        CallNextHookEx(None, code, w, l)
    }
}

/// The app in front sees Alt go down and up with nothing between, which would open its menu bar (or, with Shift,
/// change the keyboard language). A key nobody uses in between prevents both.
fn mask() {
    let ev = |up| INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VIRTUAL_KEY(MASK), dwFlags: if up { KEYEVENTF_KEYUP } else { Default::default() }, ..Default::default() } } };
    unsafe { SendInput(&[ev(false), ev(true)], size_of::<INPUT>() as i32); }
}

/// Windows lets only the program with the latest input change the front window; the hook doesn't count as input.
/// An empty mouse event, which moves and clicks nothing, does. (PowerToys does the same. Here Windows never refused even
/// without it, see `live_focus`, so this is a precaution.)
fn unlock() {
    unsafe { SendInput(&[INPUT { r#type: INPUT_MOUSE, ..Default::default() }], size_of::<INPUT>() as i32); }
}

/// Runs the hook on its own thread, so a busy UI thread can't delay typing. Returns the thread id, 0 if it failed.
fn start_hook() -> u32 {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL);
        let set = || SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook), None, 0);
        let mut h = set();
        let mut m = MSG::default();
        let _ = PeekMessageW(&mut m, None, 0, 0, PM_NOREMOVE); // gives the thread a queue before anyone posts to it
        let _ = tx.send(if h.is_ok() { GetCurrentThreadId() } else { 0 });
        if h.is_err() { return; }
        while GetMessageW(&mut m, None, 0, 0).as_bool() {
            match m.message {
                WM_MASK => mask(),
                WM_REHOOK => {
                    if let Ok(h) = h { let _ = UnhookWindowsHookEx(h); }
                    h = set();
                }
                _ => {}
            }
        }
        if let Ok(h) = h { let _ = UnhookWindowsHookEx(h); }
    });
    rx.recv().unwrap_or(0)
}

// ---- Choosing ----

/// Most recently used first, both the apps and each app's windows.
fn order(mut apps: Vec<Entry>, recent: &[isize]) -> Vec<Entry> {
    let rank = |h: HWND| recent.iter().position(|r| *r == h.0 as isize).unwrap_or(usize::MAX);
    for a in &mut apps { a.wins.sort_by_key(|w| rank(w.0)); }
    apps.retain(|a| !a.wins.is_empty());
    apps.sort_by_key(|a| rank(a.wins[0].0));
    apps
}

struct Session { apps: Vec<Entry>, sel: usize, front: isize, since: Instant, shown: bool, acted: bool, hid: bool, mouse: POINT }

impl Session {
    fn new(apps: Vec<Entry>, front: HWND, back: bool) -> Option<Session> {
        let n = apps.len();
        if n == 0 { return None; }
        // From the desktop, the first app is already the one to go to.
        let current = apps[0].wins.iter().any(|w| w.0 == front);
        let sel = if back { n - 1 } else if current { 1 % n } else { 0 };
        Some(Session { apps, sel, front: front.0 as isize, since: Instant::now(), shown: false, acted: false, hid: false, mouse: sys::cursor() })
    }
    fn select(&mut self, to: usize) { self.sel = to; self.hid = false; }
    fn step(&mut self, back: bool) {
        let n = self.apps.len();
        self.select((self.sel + if back { n - 1 } else { 1 }) % n);
    }
    /// Forget closed windows. Returns true if an app left; the selection stays on the same app or moves to its neighbour.
    fn prune(&mut self, alive: impl Fn(HWND) -> bool) -> bool {
        for a in &mut self.apps { a.wins.retain(|w| alive(w.0)); }
        let (n, before) = (self.apps.len(), self.apps[..self.sel].iter().filter(|a| !a.wins.is_empty()).count());
        self.apps.retain(|a| !a.wins.is_empty());
        self.sel = before.min(self.apps.len().saturating_sub(1));
        self.apps.len() != n
    }
}

/// The window after `front` in a fixed order, so pressing again and again visits them all.
fn next_window(mut wins: Vec<HWND>, front: HWND, back: bool) -> Option<HWND> {
    wins.sort_by_key(|h| h.0 as isize);
    let (at, n) = (wins.iter().position(|h| *h == front)?, wins.len());
    (n > 1).then(|| wins[(at + if back { n - 1 } else { 1 }) % n])
}

fn front() -> HWND {
    unsafe { let f = GetForegroundWindow(); let o = GetAncestor(f, GA_ROOTOWNER); if o.is_invalid() { f } else { o } } // a dialog counts as its window
}
fn iconic(h: HWND) -> bool { unsafe { IsIconic(h).as_bool() } }

/// Bring an app forward: windows on this desktop first, and minimized ones only if there is nothing else.
fn go(e: &Entry) {
    let mut wins: Vec<HWND> = e.wins.iter().filter(|w| w.1).map(|w| w.0).collect();
    if wins.is_empty() { wins = e.wins.iter().map(|w| w.0).collect(); }
    let up: Vec<HWND> = wins.iter().copied().filter(|h| !iconic(*h)).collect();
    unlock();
    if up.is_empty() { if let Some(h) = wins.first() { sys::focus(*h); } } else { sys::raise_all(&up); }
}

// ---- The panel ----

/// Panel width, left edge of the first tile, and tile size. Tiles shrink rather than wrap.
fn layout(n: usize, screen_w: f32) -> (f32, f32, f32) {
    let tile = TILE.min(((screen_w * 0.92 - 2.0 * PAD) / n.max(1) as f32).floor());
    let w = (tile * n as f32 + 2.0 * PAD).max(LEAST);
    (w, ((w - tile * n as f32) / 2.0).round(), tile)
}

fn hit(x: f32, y: f32, n: usize, (_, left, tile): (f32, f32, f32)) -> Option<usize> {
    (x >= left && y >= PAD && y < PAD + tile).then(|| ((x - left) / tile) as usize).filter(|i| *i < n)
}

pub struct Switcher {
    pub hwnd: HWND, glass: Glass, light: SpriteVisual, row: ContainerVisual, label: SpriteVisual, slide: Vector3KeyFrameAnimation, _target: DesktopWindowTarget,
    session: RefCell<Option<Session>>, recent: RefCell<Vec<isize>>, place: Cell<(f32, f32, f32)>, hook: Cell<u32>,
}

impl Switcher {
    pub fn new(g: &Gfx, hwnd: HWND) -> Result<Switcher> {
        let (target, root) = g.attach(hwnd)?;
        let glass = g.glass(26.0, 170)?;
        let (light, row, label) = (g.comp.CreateSpriteVisual()?, g.comp.CreateContainerVisual()?, g.comp.CreateSpriteVisual()?);
        root.Children()?.InsertAtTop(&glass.root)?;
        root.Children()?.InsertAtTop(&light)?;
        root.Children()?.InsertAtTop(&row)?;
        root.Children()?.InsertAtTop(&label)?;
        // The compositor runs this by itself, starting from wherever the highlight is at that moment.
        let slide = g.comp.CreateVector3KeyFrameAnimation()?;
        slide.SetDuration(TimeSpan { Duration: 170 * 10_000 })?;
        let ease = g.comp.CreateCubicBezierEasingFunction(Vector2 { X: 0.2, Y: 0.8 }, Vector2 { X: 0.2, Y: 1.0 })?;
        slide.InsertExpressionKeyFrameWithEasingFunction(1.0, h!("to"), &ease)?;
        Ok(Switcher { hwnd, glass, light, row, label, slide, _target: target, session: Default::default(), place: Default::default(), hook: Cell::new(0),
            recent: RefCell::new(sys::windows().iter().map(|w| w.hwnd.0 as isize).collect()) })
    }

    /// Take over the keys. Without this, or if any part fails, Windows' own keys go on working.
    pub fn start(&self) {
        UI.store(self.hwnd.0 as isize, SeqCst);
        self.hook.set(start_hook());
        if self.hook.get() == 0 { eprintln!("Alt+Tab not taken over"); }
        unsafe {
            // ponytail: read once; restart the dock after switching to a layout with another key above Tab
            let above_tab = match MapVirtualKeyW(0x29, MAPVK_VSC_TO_VK) { 0 => VK_OEM_3.0 as u32, k => k };
            let add = |id, m, k| RegisterHotKey(Some(self.hwnd), id, m | MOD_NOREPEAT, k).inspect_err(|e| eprintln!("hotkey {id} not set: {e}")).is_ok();
            add(1, MOD_ALT, above_tab);
            add(2, MOD_ALT | MOD_SHIFT, above_tab);
            let _ = add(3, MOD_WIN | MOD_SHIFT, VK_D.0 as u32) || add(3, MOD_WIN, VK_F3.0 as u32);
        }
    }

    /// A window came to the front.
    pub fn seen(&self, h: HWND) {
        // Windows' own switcher appeared: an admin window is in front, or Windows dropped our hook for being slow. Put it back.
        if self.hook.get() != 0 && sys::class_of(h) == "XamlExplorerHostIslandWindow" {
            unsafe { let _ = PostThreadMessageW(self.hook.get(), WM_REHOOK, WPARAM(0), LPARAM(0)); }
        }
        let h = unsafe { GetAncestor(h, GA_ROOTOWNER) }.0 as isize;
        let mut r = self.recent.borrow_mut();
        r.retain(|x| *x != h);
        r.insert(0, h);
        r.truncate(256);
    }

    pub fn message(&self, g: &Gfx, dock: &Dock, msg: u32, w: WPARAM, l: LPARAM) -> Result<Option<LRESULT>> {
        let at = ((l.0 as i16) as f32, ((l.0 >> 16) as i16) as f32);
        match msg {
            WM_KEY => {
                WAITING.store(0, SeqCst);
                if self.session.borrow().is_none() && matches!(w.0, NEXT | BACK) { self.begin(dock.apps(), w.0 == BACK); } else { self.act(g, w.0)?; }
            }
            WM_TIMER if w.0 == WATCH => self.watch(g)?,
            WM_MOUSEMOVE => self.hover(g, at.0, at.1)?,
            WM_LBUTTONUP => if let Some(n) = self.over(at.0, at.1) {
                if let Some(s) = self.session.borrow_mut().as_mut() { s.select(n); }
                self.stop(g, COMMIT)?;
            },
            WM_HOTKEY if w.0 == 3 => dock_menu(dock),
            WM_HOTKEY => self.cycle(dock, w.0 == 2),
            WM_MOUSEACTIVATE => return Ok(Some(LRESULT(MA_NOACTIVATE as isize))),
            WM_SYSKEYDOWN | WM_CLOSE => {}
            _ => return Ok(None),
        }
        Ok(Some(LRESULT(0)))
    }

    fn begin(&self, apps: Vec<Entry>, back: bool) {
        let f = front();
        self.seen(f); // its event may still be on the way
        let s = Session::new(order(apps, &self.recent.borrow()), f, back);
        if s.is_none() { OPEN.store(false, SeqCst); return; }
        self.session.replace(s);
        unsafe { SetTimer(Some(self.hwnd), WATCH, 30, None); }
    }

    /// End it from this side. When the hook ends it, its flag may already belong to the next Alt+Tab, so leave that alone.
    fn stop(&self, g: &Gfx, what: usize) -> Result<()> {
        OPEN.store(false, SeqCst);
        self.act(g, what)
    }

    fn end(&self) -> Option<Session> {
        let s = self.session.take();
        unsafe {
            let _ = KillTimer(Some(self.hwnd), WATCH);
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
        if let Ok(c) = self.row.Children() { let _ = c.RemoveAll(); }
        s
    }

    fn act(&self, g: &Gfx, what: usize) -> Result<()> {
        let mut held = self.session.borrow_mut();
        let Some(s) = held.as_mut() else { return Ok(()) };
        match what {
            NEXT | BACK => { s.step(what == BACK); if s.shown { self.mark(g, s, true)?; } }
            QUIT | HIDE => {
                s.acted = true;
                s.hid = what == HIDE;
                for (h, here) in &s.apps[s.sel].wins {
                    unsafe { let _ = if what == QUIT { PostMessageW(Some(*h), WM_CLOSE, WPARAM(0), LPARAM(0)).is_ok() } else { *here && ShowWindowAsync(*h, SW_MINIMIZE).as_bool() }; }
                }
            }
            _ => {
                drop(held);
                // After H, letting go leaves the app minimized instead of bringing it straight back.
                if let Some(s) = self.end().filter(|s| what == COMMIT && !s.hid) { go(&s.apps[s.sel]); }
            }
        }
        Ok(())
    }

    /// Every 30 ms during Alt+Tab: show the panel when due, notice closed apps, and never stay open without Alt.
    fn watch(&self, g: &Gfx) -> Result<()> {
        let moved = { let s = self.session.borrow(); let Some(s) = s.as_ref() else { return Ok(()) }; !s.acted && front().0 as isize != s.front };
        if moved { return self.stop(g, CANCEL); } // something else came to the front, possibly an admin window that hides Alt from us
        if !down(VK_MENU) { return self.stop(g, COMMIT); }
        let mut held = self.session.borrow_mut();
        let Some(s) = held.as_mut() else { return Ok(()) };
        let gone = s.prune(|h| unsafe { IsWindowVisible(h).as_bool() });
        if s.apps.is_empty() { drop(held); return self.stop(g, CANCEL); }
        if gone && s.shown || !s.shown && s.since.elapsed() >= DELAY { self.show(g, s)?; }
        Ok(())
    }

    fn show(&self, g: &Gfx, s: &mut Session) -> Result<()> {
        let mut m = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        unsafe { let _ = GetMonitorInfoW(MonitorFromWindow(HWND(s.front as _), MONITOR_DEFAULTTOPRIMARY), &mut m); }
        let r = m.rcMonitor;
        let place = layout(s.apps.len(), (r.right - r.left) as f32);
        let (w, left, tile) = place;
        let h = 2.0 * PAD + tile + LABEL - 8.0;
        self.place.set(place);
        self.glass.resize(w, h)?;
        let kids = self.row.Children()?;
        kids.RemoveAll()?;
        let px = (tile * 0.79).round();
        for (n, a) in s.apps.iter().enumerate() {
            let v = g.comp.CreateSpriteVisual()?;
            if let Some(b) = &a.icon { v.SetBrush(b)?; }
            v.SetSize(Vector2 { X: px, Y: px })?;
            v.SetOffset(Vector3 { X: (left + n as f32 * tile + (tile - px) / 2.0).round(), Y: (PAD + (tile - px) / 2.0).round(), Z: 0.0 })?;
            kids.InsertAtTop(&v)?;
        }
        self.light.SetSize(Vector2 { X: tile, Y: tile })?;
        self.light.SetBrush(&g.draw(tile, tile, |dc| unsafe {
            let ink = dc.CreateSolidColorBrush(&D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 0.2 }, None)?;
            dc.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: D2D_RECT_F { left: 0.0, top: 0.0, right: tile, bottom: tile }, radiusX: tile * 0.17, radiusY: tile * 0.17 }, &ink);
            Ok(())
        })?)?;
        self.mark(g, s, s.shown)?;
        if !s.shown { s.mouse = sys::cursor(); }
        s.shown = true;
        unsafe { SetWindowPos(self.hwnd, Some(HWND_TOPMOST), (r.left + r.right - w as i32) / 2, (r.top + r.bottom - h as i32) / 2, w as i32, h as i32, SWP_NOACTIVATE | SWP_SHOWWINDOW) }
    }

    /// Put the highlight and the name on the selected app.
    fn mark(&self, g: &Gfx, s: &Session, glide: bool) -> Result<()> {
        let (w, left, tile) = self.place.get();
        let x = left + s.sel as f32 * tile;
        let to = Vector3 { X: x, Y: PAD, Z: 0.0 };
        if glide {
            self.slide.SetVector3Parameter(h!("to"), to)?;
            self.light.StartAnimation(h!("Offset"), &self.slide)?;
        } else {
            self.light.StopAnimation(h!("Offset"))?;
            self.light.SetOffset(to)?;
        }
        let (text, tw) = g.text(&s.apps[s.sel].name, w!("Segoe UI Variable Text"), 15.0, false, w - 2.0 * PAD)?;
        let size = Vector2 { X: tw.ceil() + 2.0, Y: 24.0 };
        self.label.SetBrush(&g.draw(size.X, size.Y, |dc| unsafe {
            dc.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let ink = dc.CreateSolidColorBrush(&D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 0.96 }, None)?;
            dc.DrawTextLayout(Vector2 { X: 1.0, Y: 1.0 }, &text, &ink, D2D1_DRAW_TEXT_OPTIONS_NONE);
            Ok(())
        })?)?;
        self.label.SetSize(size)?;
        let lx = (x + (tile - size.X) / 2.0).min(w - PAD - size.X).max(PAD);
        self.label.SetOffset(Vector3 { X: lx.round(), Y: PAD + tile + 6.0, Z: 0.0 })
    }

    fn over(&self, x: f32, y: f32) -> Option<usize> {
        hit(x, y, self.session.borrow().as_ref()?.apps.len(), self.place.get())
    }
    fn hover(&self, g: &Gfx, x: f32, y: f32) -> Result<()> {
        let Some(n) = self.over(x, y) else { return Ok(()) };
        let mut held = self.session.borrow_mut();
        let Some(s) = held.as_mut() else { return Ok(()) };
        // The panel opening under a resting cursor is not a choice.
        if sys::cursor() == s.mouse || n == s.sel { return Ok(()); }
        s.mouse = POINT { x: i32::MIN, y: 0 };
        s.select(n);
        self.mark(g, s, true)
    }

    /// Next window of the app in front.
    fn cycle(&self, dock: &Dock, back: bool) {
        mask();
        let f = front();
        let Some(app) = dock.apps().into_iter().find(|a| a.wins.iter().any(|w| w.0 == f)) else { return };
        let wins = app.wins.iter().filter(|w| w.1 && !iconic(w.0)).map(|w| w.0).collect();
        if let Some(h) = next_window(wins, f, back) { sys::focus(h); }
    }
}

/// Every app in the dock and its windows as a plain Windows menu, which the keyboard and Narrator already understand.
fn dock_menu(dock: &Dock) {
    let apps = dock.apps();
    let (items, does) = menu_items(&apps, sys::text_of);
    let items: Vec<(usize, &str)> = items.iter().enumerate().map(|(n, t)| (n + 1, t.as_str())).collect();
    let mut r = RECT::default();
    unsafe {
        let _ = GetWindowRect(dock.hwnd, &mut r);
        let _ = PostMessageW(Some(dock.hwnd), WM_KEYDOWN, WPARAM(VK_DOWN.0 as usize), LPARAM(0)); // the menu reads it and starts on the first line
    }
    let at = POINT { x: (r.left + r.right) / 2, y: r.bottom - (crate::dock::BAR + crate::dock::FLOAT) as i32 - 8 };
    match sys::menu(dock.hwnd, Some(at), &items).checked_sub(1).and_then(|n| does.get(n)) {
        Some((_, Some(h))) => sys::focus(*h),
        Some((a, None)) => sys::launch(&apps[*a].target),
        None => {}
    }
}

/// A line per window, or one for an app that isn't running; and for each the app and window it stands for.
fn menu_items(apps: &[Entry], title: impl Fn(HWND) -> String) -> (Vec<String>, Vec<(usize, Option<HWND>)>) {
    let (mut items, mut does) = (vec![], vec![]);
    for (n, a) in apps.iter().enumerate() {
        if a.wins.is_empty() { items.push(format!("{} (not open)", a.name).replace('&', "&&")); does.push((n, None)); }
        for (h, here) in &a.wins {
            let t = title(*h);
            let short: String = t.chars().take(60).collect();
            let cut = if short.len() < t.len() { "\u{2026}" } else { "" };
            items.push(format!("{}: {short}{cut}{}", a.name, if *here { "" } else { " (other desktop)" }).replace('&', "&&"));
            does.push((n, Some(*h)));
        }
    }
    (items, does)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn h(n: isize) -> HWND { HWND(n as _) }
    fn app(name: &str, wins: &[isize]) -> Entry { Entry { name: name.into(), target: String::new(), icon: None, wins: wins.iter().map(|w| (h(*w), true)).collect() } }
    const ALT: Mods = Mods { alt: true, ctrl: false, shift: false, win: false };
    const NONE: Mods = Mods { alt: false, ctrl: false, shift: false, win: false };
    const TAB: u16 = VK_TAB.0;
    fn keys() -> Keys { Keys { open: false, held: [false; 256] } }

    #[test]
    fn a_tap_takes_only_tab() {
        let mut k = keys();
        assert_eq!(k.key(VK_LMENU.0, true, NONE, false), (false, None));
        assert_eq!(k.key(TAB, true, ALT, false), (true, Some(NEXT)));
        assert_eq!(k.key(TAB, false, ALT, false), (true, None));
        assert_eq!(k.key(VK_LMENU.0, false, ALT, false), (false, Some(COMMIT))); // the app must see Alt go up
        for vk in [TAB, VK_Q.0, VK_ESCAPE.0, VK_LMENU.0] { assert_eq!((k.key(vk, true, NONE, false), k.key(vk, false, NONE, false)), ((false, None), (false, None))); }
    }
    #[test]
    fn keys_while_open() {
        let mut k = keys();
        k.key(TAB, true, ALT, false);
        assert_eq!(k.key(TAB, true, Mods { shift: true, ..ALT }, false), (true, Some(BACK)));
        for (vk, tell) in [(VK_RIGHT, Some(NEXT)), (VK_LEFT, Some(BACK)), (VK_Q, Some(QUIT)), (VK_H, Some(HIDE)), (VK_F4, None)] { assert_eq!(k.key(vk.0, true, ALT, false), (true, tell)); }
        for vk in [VK_LSHIFT, VK_LMENU, VK_VOLUME_UP] { assert_eq!(k.key(vk.0, true, ALT, false), (false, None)); }
        assert_eq!(k.key(VK_L.0, true, Mods { win: true, ..ALT }, false), (false, None)); // Win+L still locks
        assert_eq!(k.key(VK_ESCAPE.0, true, ALT, false), (true, Some(CANCEL)));
        assert_eq!(k.key(VK_ESCAPE.0, true, ALT, false), (true, None)); // repeat must not become Alt+Esc
        assert_eq!(k.key(VK_ESCAPE.0, false, ALT, false), (true, None));
        assert_eq!(k.key(VK_LMENU.0, false, ALT, false), (false, None));
    }
    #[test]
    fn left_to_windows() {
        for m in [NONE, Mods { ctrl: true, ..ALT }, Mods { win: true, ..ALT }] { assert_eq!(keys().key(TAB, true, m, false), (false, None)); }
        assert_eq!(keys().key(TAB, true, ALT, true), (false, None)); // our UI thread is stuck
    }
    #[test]
    fn a_missed_alt_release_lets_go_of_the_keyboard() {
        let mut k = keys();
        k.key(TAB, true, ALT, false);
        assert_eq!(k.key(VK_A.0, true, NONE, false), (false, Some(CANCEL)));
        assert!(!k.open && k.key(TAB, true, NONE, false) == (false, None));
    }
    #[test]
    fn most_recent_first_and_the_previous_app_is_chosen() {
        let recent = [5, 3, 9, 1];
        let mk = || order(vec![app("a", &[1, 2]), app("b", &[3, 5]), app("c", &[]), app("d", &[9])], &recent);
        let a = mk();
        assert_eq!(a.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), ["b", "d", "a"]);
        assert_eq!(a[0].wins[0].0, h(5));
        assert_eq!(Session::new(mk(), h(5), false).unwrap().sel, 1);
        assert_eq!(Session::new(mk(), h(5), true).unwrap().sel, 2);
        assert_eq!(Session::new(mk(), h(77), false).unwrap().sel, 0); // from the desktop
        assert_eq!(Session::new(vec![app("a", &[1])], h(1), false).unwrap().sel, 0);
        assert!(Session::new(vec![], h(1), false).is_none());
    }
    #[test]
    fn stepping_wraps_and_closing_keeps_the_place() {
        let mut s = Session::new(vec![app("a", &[1]), app("b", &[2]), app("c", &[3])], h(1), false).unwrap();
        s.step(false); s.step(false);
        assert_eq!(s.sel, 0);
        s.step(true);
        assert_eq!(s.sel, 2);
        assert!(s.prune(|w| w != h(1)) && s.apps[s.sel].name == "c");
        assert!(s.prune(|w| w != h(3)) && s.apps[s.sel].name == "b");
        assert!(!s.prune(|_| true) && s.prune(|_| false) && s.apps.is_empty());
    }
    #[test]
    fn windows_of_an_app_are_all_visited() {
        let (mut at, mut seen) = (h(7), vec![]);
        for _ in 0..3 { at = next_window(vec![h(7), h(2), h(4)], at, false).unwrap(); seen.push(at); } // given in changing z-order
        assert_eq!(seen, [h(2), h(4), h(7)]);
        assert_eq!(next_window(vec![h(2), h(4)], h(2), true), Some(h(4)));
        assert_eq!(next_window(vec![h(2)], h(2), false), None);
    }
    #[test]
    fn tiles_fit_and_are_found() {
        for n in 1..=28 {
            let p = layout(n, 1920.0);
            assert!(p.0 <= 1920.0 && p.1 >= PAD - 1.0 && p.1 + p.2 * n as f32 <= p.0 - PAD + 1.0);
            for i in 0..n { assert_eq!(hit(p.1 + (i as f32 + 0.5) * p.2, PAD + 5.0, n, p), Some(i)); }
            assert_eq!([hit(p.1 - 2.0, PAD + 5.0, n, p), hit(p.0 - 2.0, PAD + 5.0, n, p), hit(p.1 + 5.0, 5.0, n, p)], [None; 3]);
        }
    }
    #[test]
    fn menu_lists_every_window_and_closed_apps() {
        let mut a = app("Files & co", &[1, 2]);
        a.wins[1].1 = false;
        let (items, does) = menu_items(&[a, app("Mail", &[])], |w| format!("w{}", w.0 as isize));
        assert_eq!(items, ["Files && co: w1", "Files && co: w2 (other desktop)", "Mail (not open)"]);
        assert_eq!(does, [(0, Some(h(1))), (0, Some(h(2))), (1, None)]);
    }

    unsafe extern "system" fn plain(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT { unsafe { DefWindowProcW(h, m, w, l) } }
    fn pump(ms: u64) {
        let (t, mut m) = (Instant::now(), MSG::default());
        while t.elapsed() < Duration::from_millis(ms) {
            unsafe { while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() { DispatchMessageW(&m); } }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    fn window(ex: WINDOW_EX_STYLE, style: WINDOW_STYLE, name: PCWSTR) -> HWND {
        unsafe {
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(plain), lpszClassName: w!("switcher_test"), ..Default::default() });
            CreateWindowExW(ex, w!("switcher_test"), name, style, 2500, 300, 420, 240, None, None, None, None).unwrap()
        }
    }

    /// Draws the panel on the last monitor for about 6 s, moving the highlight. Takes no keys.
    /// cargo test live_panel -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_panel() {
        unsafe {
            let _ = windows::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let g = Gfx::new().unwrap();
            let hwnd = window(WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP, WS_POPUP, w!("panel"));
            let anchor = window(WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, WS_POPUP, w!("anchor")); // decides the monitor; stays hidden
            let sw = Switcher::new(&g, hwnd).unwrap();
            let mut apps: Vec<Entry> = vec![];
            let t = Instant::now();
            let wins = sys::windows();
            println!("{} windows listed in {:?}", wins.len(), t.elapsed());
            for w in wins {
                let name = sys::app_name(&w.target);
                if let Some(a) = apps.iter_mut().find(|a| a.name == name) { a.wins.push((w.hwnd, w.here)); continue; }
                apps.push(Entry { icon: g.icon(&w.target, 128.0).ok().map(|b| b.cast().unwrap()), name, target: w.target, wins: vec![(w.hwnd, w.here)] });
            }
            println!("apps: {:?}", apps.iter().map(|a| (&a.name, a.wins.len())).collect::<Vec<_>>());
            let n = apps.len();
            let mut s = Session::new(order(apps, &sw.recent.borrow()), front(), false).unwrap();
            s.front = anchor.0 as isize;
            let t = Instant::now();
            sw.show(&g, &mut s).unwrap();
            println!("panel built in {:?}", t.elapsed());
            sw.session.replace(Some(s));
            assert!(IsWindowVisible(hwnd).as_bool() && GetForegroundWindow() != hwnd);
            println!("SHOWN");
            pump(2500);
            for _ in 0..n.saturating_sub(2) { sw.act(&g, NEXT).unwrap(); pump(60); }
            println!("MOVED");
            pump(2500);
            sw.act(&g, CANCEL).unwrap();
            assert!(!IsWindowVisible(hwnd).as_bool() && sw.session.borrow().is_none());
        }
    }

    /// Installs the real hook and hotkeys for under a second and checks they come and go. Alt+Tab works as ours meanwhile.
    #[test]
    #[ignore]
    fn live_hook() {
        unsafe {
            println!("key above Tab is {:#x}", MapVirtualKeyW(0x29, MAPVK_VSC_TO_VK));
            let g = Gfx::new().unwrap();
            let hwnd = window(WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP, WS_POPUP, w!("hook"));
            let sw = Switcher::new(&g, hwnd).unwrap();
            sw.start();
            let id = sw.hook.get();
            assert!(id != 0);
            for n in 1..=3 { assert!(UnregisterHotKey(Some(hwnd), n).is_ok(), "hotkey {n} was not registered"); }
            assert!(PostThreadMessageW(id, WM_REHOOK, WPARAM(0), LPARAM(0)).is_ok());
            pump(200);
            let thread = OpenThread(THREAD_SYNCHRONIZE, false, id).unwrap(); // still alive after hooking again
            PostThreadMessageW(id, WM_QUIT, WPARAM(0), LPARAM(0)).unwrap();
            assert_eq!(WaitForSingleObject(thread, 1000), WAIT_OBJECT_0);
            let _ = CloseHandle(thread);
        }
    }

    /// Does `unlock` let a background program bring a window forward? Takes the focus for a moment, with its own window only.
    #[test]
    #[ignore]
    fn live_focus() {
        unsafe {
            let try_it = |with: bool| {
                let w = window(WS_EX_NOACTIVATE, WS_OVERLAPPEDWINDOW, w!("Switcher focus test"));
                let _ = ShowWindow(w, SW_SHOWNOACTIVATE);
                pump(60);
                let before = GetForegroundWindow();
                if with { go(&Entry { name: String::new(), target: String::new(), icon: None, wins: vec![(w, true)] }); } else { let _ = SetForegroundWindow(w); }
                let got = GetForegroundWindow() == w;
                let _ = DestroyWindow(w);
                pump(150);
                println!("unlock {with}: front {got}; front before {}, after {}", sys::class_of(before), sys::class_of(GetForegroundWindow()));
                got
            };
            // Another program must have had the latest input, or Windows lets us through anyway. This event does nothing else.
            let other = "Add-Type -Name M -Namespace T -MemberDefinition '[DllImport(\"user32.dll\")] public static extern void mouse_event(uint f,int x,int y,uint d,System.IntPtr e);'; [T.M]::mouse_event(0,0,0,0,0)";
            assert!(std::process::Command::new("powershell").args(["-NoProfile", "-Command", other]).status().unwrap().success());
            println!("without unlock: {}", try_it(false));
            assert!(std::process::Command::new("powershell").args(["-NoProfile", "-Command", other]).status().unwrap().success());
            assert!(try_it(true));
        }
    }

    /// Real switching, hiding and quitting with our own windows, and the menu. Has the focus for about a second.
    #[test]
    #[ignore]
    fn live_switch() {
        unsafe {
            let g = Gfx::new().unwrap();
            let sw = Switcher::new(&g, window(WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP, WS_POPUP, w!("panel"))).unwrap();
            let open = |n| { let w = window(Default::default(), WS_OVERLAPPEDWINDOW, n); let _ = ShowWindow(w, SW_SHOWNOACTIVATE); w };
            let (a1, a2, b) = (open(w!("Switch A1")), open(w!("Switch A2")), open(w!("Switch B")));
            let _ = ShowWindow(b, SW_SHOWMINNOACTIVE);
            let apps = || vec![
                Entry { name: "A".into(), target: String::new(), icon: None, wins: vec![(a1, true), (a2, true)] },
                Entry { name: "B".into(), target: String::new(), icon: None, wins: vec![(b, true)] }];
            let below = |h| { let mut n = h; loop { n = GetWindow(n, GW_HWNDNEXT).unwrap(); if IsWindowVisible(n).as_bool() { return n; } } };
            sw.seen(b); sw.seen(a2); sw.seen(a1);
            go(&apps()[0]);
            pump(100);
            assert!(GetForegroundWindow() == a1 && below(a1) == a2, "both windows come forward");
            // A quick tap goes to the previous app, here a minimized one, and the panel never shows.
            let tap = || { sw.begin(apps(), false); assert!(!IsWindowVisible(sw.hwnd).as_bool()); sw.act(&g, COMMIT).unwrap(); pump(120); sw.seen(GetForegroundWindow()); GetForegroundWindow() };
            assert!(tap() == b && !iconic(b), "minimized app restored");
            assert_eq!(tap(), a1);
            assert_eq!(tap(), b);
            // H on the other app: it minimizes, and letting go leaves it that way.
            sw.begin(apps(), false);
            sw.act(&g, HIDE).unwrap();
            pump(120);
            sw.act(&g, COMMIT).unwrap();
            pump(60);
            assert!(iconic(a1) && iconic(a2) && GetForegroundWindow() == b);
            // Q on the other app closes its windows only.
            sw.begin(apps(), false);
            sw.act(&g, QUIT).unwrap();
            pump(120);
            sw.end();
            assert!(!IsWindow(Some(a1)).as_bool() && !IsWindow(Some(a2)).as_bool() && IsWindow(Some(b)).as_bool());
            // The menu starts on its first line when sent Down, as dock_menu does. Enter, sent to our own window, picks it.
            for k in [VK_DOWN, VK_RETURN] { PostMessageW(Some(b), WM_KEYDOWN, WPARAM(k.0 as usize), LPARAM(0)).unwrap(); }
            assert_eq!(sys::menu(b, Some(POINT { x: 2800, y: 700 }), &[(1, "First"), (2, "Second")]), 1);
            let _ = DestroyWindow(b);
        }
    }
}
