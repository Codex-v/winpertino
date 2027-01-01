//! Windows fly into their dock icon when minimized, and out of it when restored or opened.
//!
//! It runs on its own thread, so neither a slow dock refresh nor an open menu makes it stutter.
//! The picture is a live DWM thumbnail, cut into strips, on a click-through overlay. Windows keeps one for minimized windows too.
//! Other programs' windows are only ever asked to restore; nothing about them is changed.
use crate::sys;
use std::{cell::RefCell, collections::HashMap, ffi::c_void, sync::{Mutex, atomic::{AtomicU32, Ordering::Relaxed}}, time::{Duration, Instant}};
use windows::{UI::Composition::{Desktop::DesktopWindowTarget, *}, Win32::{Foundation::*, Graphics::{Direct2D::D2D1CreateDevice, Direct3D::*, Direct3D11::*, DirectComposition::*, Dwm::*, Dxgi::IDXGIDevice, Gdi::*},
    System::{LibraryLoader::*, Threading::GetCurrentThreadId, WinRT::{Composition::*, *}}, UI::{Accessibility::*, WindowsAndMessaging::*}}, core::*};
use windows_numerics::{Matrix4x4, Vector2, Vector3};

const SECONDS: f32 = 0.32;
const STRIPS: i32 = 32;
const MOST: usize = 6; // flights at once, e.g. Win+D
const SHADOW: i32 = 56; // how far a window's shadow reaches

/// A dock icon: its app, that app's windows, the middle of the icon on screen, and its size.
pub struct Spot { pub key: String, pub wins: Vec<isize>, pub x: f32, pub y: f32, pub size: f32 }
#[derive(Default)]
struct Shared { spots: Vec<Spot>, edge: (f32, f32), rects: Option<HashMap<isize, RECT>>, restore: Vec<isize>, opening: Option<String>, launched: bool }
static SHARED: Mutex<Shared> = Mutex::new(Shared { spots: vec![], edge: (0.0, 0.0), rects: None, restore: vec![], opening: None, launched: false });
static THREAD: AtomicU32 = AtomicU32::new(0);

fn shared<T>(f: impl FnOnce(&mut Shared) -> T) -> T { f(&mut SHARED.lock().unwrap_or_else(|e| e.into_inner())) }
/// Requests wait in `SHARED`, because other code's message loops may swallow a message sent to a thread.
fn wake() -> bool {
    let t = THREAD.load(Relaxed);
    t != 0 && unsafe { PostThreadMessageW(t, WM_NULL, WPARAM(0), LPARAM(0)) }.is_ok()
}

/// Where the icons are now. `edge` is the middle of the dock's screen edge, for windows without an icon.
pub fn aim(spots: Vec<Spot>, edge: (f32, f32)) { shared(|s| { s.spots = spots; s.edge = edge; }) }

/// Remember where a window is: once it is minimized, Windows no longer says (snapped windows especially).
pub fn note(h: HWND) {
    if unsafe { IsIconic(h).as_bool() || !IsWindowVisible(h).as_bool() } { return; }
    if let Some(r) = bounds(h) { shared(|s| { s.rects.get_or_insert_default().insert(h.0 as isize, r); }) }
}
/// Forget closed windows.
pub fn prune() { shared(|s| if let Some(r) = &mut s.rects { r.retain(|h, _| unsafe { IsWindow(Some(HWND(*h as _))) }.as_bool()) }) }

/// Fly a minimized window out of the dock, then restore it. False if we can't, so the caller should restore it.
pub fn restore(h: HWND) -> bool {
    shared(|s| s.restore.push(h.0 as isize));
    let ok = wake();
    if !ok { shared(|s| s.restore.clear()); }
    ok
}

/// The dock is starting this app: its next window grows out of the icon.
pub fn opening(key: &str) { shared(|s| { s.opening = Some(key.into()); s.launched = true; }); wake(); }

/// The supervisor sets DC_NO_FX after repeated crashes, since this relies on undocumented Windows calls.
pub fn start() { if std::env::var_os("DC_NO_FX").is_none() { std::thread::spawn(run); } }

type Box4 = (f32, f32, f32, f32); // left, top, right, bottom

fn smooth(x: f32) -> f32 { let x = x.clamp(0.0, 1.0); x * x * (3.0 - 2.0 * x) }
fn mix(a: f32, b: f32, k: f32) -> f32 { a + (b - a) * k }

/// Genie curve. Where the line `v` (0 top, 1 bottom) of a window lies at time `t` (0 window, 1 icon): y, left, right.
/// First the bottom is pulled down into the icon, then the rest pours after it.
fn genie(w: Box4, (x, y, half): (f32, f32, f32), t: f32, v: f32) -> (f32, f32, f32) {
    let (pull, pour) = (smooth(t / 0.55), smooth((t - 0.15) / 0.85));
    let line = mix(mix(w.1, y, pour), mix(w.3, y, pull), v);
    let narrow = smooth((line - w.1) / (y - w.1).max(1.0)) * pull;
    (line, mix(w.0, x - half, narrow), mix(w.2, x + half, narrow))
}

/// Maps a w by h rectangle onto the shape between two level lines (y, left, right), so neighbouring strips meet exactly.
fn trapezoid(w: f32, h: f32, a: (f32, f32, f32), b: (f32, f32, f32)) -> Matrix4x4 {
    let q = (a.2 - a.1) / (b.2 - b.1).max(0.01); // perspective: how much "further away" the lower line is
    Matrix4x4 { M11: (a.2 - a.1) / w, M21: (q * b.1 - a.1) / h, M22: (q * b.0 - a.0) / h, M24: (q - 1.0) / h,
        M33: 1.0, M41: a.1, M42: a.0, M44: 1.0, ..Default::default() }
}

/// Visible frame, without the invisible resize borders. Thumbnails show exactly this.
fn bounds(h: HWND) -> Option<RECT> {
    let mut r = RECT::default();
    unsafe { DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS, &mut r as *mut _ as _, 16).ok()?; }
    (r.right > r.left && r.bottom > r.top).then_some(r)
}
fn monitor(r: RECT) -> MONITORINFO {
    let mut m = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    unsafe { let _ = GetMonitorInfoW(MonitorFromRect(&r, MONITOR_DEFAULTTONEAREST), &mut m); }
    m
}
fn union(a: RECT, b: RECT) -> RECT { RECT { left: a.left.min(b.left), top: a.top.min(b.top), right: a.right.max(b.right), bottom: a.bottom.max(b.bottom) } }
fn meets(a: RECT, b: RECT) -> bool { a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom }
fn holds(a: RECT, b: RECT) -> bool { a.left <= b.left && a.top <= b.top && a.right >= b.right && a.bottom >= b.bottom }
fn style(h: HWND, which: WINDOW_LONG_PTR_INDEX) -> u32 { unsafe { GetWindowLongPtrW(h, which) as u32 } }

/// May its picture be shown? Not if it refuses capture, is a full-screen app, or sits on another desktop.
fn allowed(h: HWND, at: RECT) -> bool {
    let (mut private, mut cloaked) = (0u32, 0u32);
    unsafe {
        if GetWindowDisplayAffinity(h, &mut private).is_err() || private != 0 { return false; }
        let _ = DwmGetWindowAttribute(h, DWMWA_CLOAKED, &mut cloaked as *mut _ as _, 4);
    }
    let full = holds(at, monitor(at).rcMonitor) && style(h, GWL_STYLE) & WS_CAPTION.0 != WS_CAPTION.0;
    cloaked == 0 && !full && style(h, GWL_EXSTYLE) & WS_EX_TOOLWINDOW.0 == 0
}

/// Where a minimized window was, given the size of its picture.
fn place_of(h: HWND, size: SIZE) -> RECT {
    let fits = |r: &RECT| r.right - r.left == size.cx && r.bottom - r.top == size.cy;
    if let Some(r) = shared(|s| s.rects.as_ref()?.get(&(h.0 as isize)).copied()).filter(fits) { return r; }
    let mut p = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
    unsafe { let _ = GetWindowPlacement(h, &mut p); }
    let (n, m) = (p.rcNormalPosition, monitor(p.rcNormalPosition));
    let (left, top) = if p.flags.contains(WPF_RESTORETOMAXIMIZED) { (m.rcWork.left, m.rcWork.top) } else {
        // Placement leaves out reserved screen edges, and includes the invisible borders.
        (n.left + m.rcWork.left - m.rcMonitor.left + (n.right - n.left - size.cx) / 2, n.top + m.rcWork.top - m.rcMonitor.top)
    };
    RECT { left, top, right: left + size.cx, bottom: top + size.cy }
}

fn target(h: HWND, key: Option<&str>) -> (f32, f32, f32) {
    shared(|s| s.spots.iter().find(|p| p.wins.contains(&(h.0 as isize)) || key == Some(&p.key))
        .map_or((s.edge.0, s.edge.1, 12.0), |p| (p.x, p.y, p.size * 0.42)))
}

/// Everything visible behind a window, lowest first, so the window itself can be painted over. None if that can't be done well.
fn behind(h: HWND, area: RECT) -> Option<Vec<(HWND, RECT)>> {
    let mut v = vec![];
    let seen = |w: HWND| unsafe {
        let mut cloaked = 0u32;
        let _ = DwmGetWindowAttribute(w, DWMWA_CLOAKED, &mut cloaked as *mut _ as _, 4);
        if !IsWindowVisible(w).as_bool() || IsIconic(w).as_bool() || cloaked != 0 { return None; }
        bounds(w).filter(|r| meets(*r, area))
    };
    unsafe {
        let mut w = h;
        while let Ok(up) = GetWindow(w, GW_HWNDPREV) {
            if style(up, GWL_EXSTYLE) & WS_EX_TOPMOST.0 != 0 { break; }
            if seen(up).is_some() { return None; } // partly covered itself
            w = up;
        }
        w = h;
        while let Ok(down) = GetWindow(w, GW_HWNDNEXT) {
            w = down;
            let Some(r) = seen(w) else { continue };
            let mut private = 0u32;
            if GetWindowDisplayAffinity(w, &mut private).is_err() || private != 0 || v.len() == 12 { return None; }
            v.push((w, r));
            if holds(r, area) && style(w, GWL_EXSTYLE) & WS_EX_LAYERED.0 == 0 { break; }
        }
    }
    v.reverse();
    Some(v)
}

/// A compositor that can also hold thumbnails of other windows. Undocumented, but unchanged since Windows 10
/// (dwmapi #147 and the compositor's partner factory). If either is ever missing, windows just don't fly.
struct Stage { comp: Compositor, device: IDCompositionDesktopDevice, thumbnail: MakeThumbnail }
type MakeThumbnail = unsafe extern "system" fn(HWND, HWND, u32, *const DWM_THUMBNAIL_PROPERTIES, *mut c_void, *mut *mut c_void, *mut isize) -> HRESULT;
type MakeCompositor = unsafe extern "system" fn(*mut c_void, *mut c_void, *mut c_void, *const GUID, *mut *mut c_void) -> HRESULT;

impl Stage {
    fn new() -> Result<Stage> {
        unsafe {
            let mut d3d = None;
            D3D11CreateDevice(None, D3D_DRIVER_TYPE_HARDWARE, HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT, None, D3D11_SDK_VERSION, Some(&mut d3d), None, None)?;
            let d2d = D2D1CreateDevice(&d3d.ok_or(E_FAIL)?.cast::<IDXGIDevice>()?, None)?;
            let mut p = std::ptr::null_mut();
            factory::<Compositor, IInspectable>()?.query(&GUID::from_u128(0x22118adf_23f1_4801_bcfa_66cbf48cc51b), &mut p).ok()?;
            let partner = IUnknown::from_raw(p);
            let create: MakeCompositor = std::mem::transmute(*(*(p as *const *const usize)).add(6)); // the first method after IInspectable's six
            let mut c = std::ptr::null_mut();
            create(partner.as_raw(), d2d.as_raw(), std::ptr::null_mut(), &Compositor::IID, &mut c).ok()?;
            let comp = Compositor::from_raw(c);
            let dll = LoadLibraryExW(w!("dwmapi.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32)?;
            let f = GetProcAddress(dll, PCSTR(147 as _)).ok_or(E_NOTIMPL)?;
            Ok(Stage { device: comp.cast()?, comp, thumbnail: std::mem::transmute(f) })
        }
    }
    /// Live picture of part of a window. It must be made at the origin; move the container instead.
    fn picture(&self, over: HWND, of: HWND, src: RECT, thumbs: &mut Vec<isize>) -> Result<ContainerVisual> {
        const ENABLE_3D: u32 = 0x400_0000; // lets it be transformed
        let p = DWM_THUMBNAIL_PROPERTIES { dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_RECTSOURCE | DWM_TNP_VISIBLE | DWM_TNP_OPACITY | ENABLE_3D,
            rcDestination: shift(src, src.left, src.top), rcSource: src, opacity: 255, fVisible: true.into(), ..Default::default() };
        let (mut v, mut t) = (std::ptr::null_mut(), 0);
        unsafe {
            (self.thumbnail)(over, of, 2, &p, self.device.as_raw(), &mut v, &mut t).ok()?;
            thumbs.push(t);
            if v.is_null() { return Err(E_FAIL.into()); }
            let holder = self.comp.CreateContainerVisual()?;
            holder.SetSize(Vector2 { X: (src.right - src.left) as f32, Y: (src.bottom - src.top) as f32 })?;
            holder.Children()?.InsertAtTop(&IUnknown::from_raw(v).cast::<Visual>()?)?;
            Ok(holder)
        }
    }
}

struct Strip { sprite: SpriteVisual, top: i32, bottom: i32 }
struct Flight {
    win: HWND, over: HWND, origin: POINT, from: RECT, to: (f32, f32, f32), strips: Vec<Strip>, root: ContainerVisual, thumbs: Vec<isize>,
    device: IDCompositionDesktopDevice, _keep: Option<(DesktopWindowTarget, ContainerVisual)>,
    t: f32, home: bool, // 0 window, 1 icon; `home` is towards the icon
    cover: bool, // the real window is on screen, hidden behind a picture of what is below it
    restore: bool, // still minimized: restore it on landing
    landed: Option<Instant>,
}

impl Drop for Flight {
    fn drop(&mut self) {
        unsafe {
            if self.restore { let _ = ShowWindowAsync(self.win, SW_RESTORE); }
            for t in self.thumbs.drain(..) { let _ = DwmUnregisterThumbnail(t); }
            let _ = DestroyWindow(self.over);
        }
    }
}

impl Flight {
    fn new(st: &Stage, win: HWND, home: bool, cover: bool, t: f32, to: (f32, f32, f32), strips: i32) -> Result<Flight> {
        unsafe {
            let no = || Error::from(S_FALSE); // not a failure: this one just shouldn't fly
            let mut a = ANIMATIONINFO { cbSize: size_of::<ANIMATIONINFO>() as u32, iMinAnimate: 0 };
            let _ = SystemParametersInfoW(SPI_GETANIMATION, a.cbSize, Some(&mut a as *mut _ as _), Default::default());
            if a.iMinAnimate != 0 { return Err(no()); } // Windows is animating already
            let over = CreateWindowExW(WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP | WS_EX_LAYERED | WS_EX_TRANSPARENT,
                w!("desktop_custom_fx"), w!(""), WS_POPUP, 0, 0, 1, 1, None, None, None, None)?;
            let root = st.comp.CreateContainerVisual()?;
            let mut f = Flight { win, over, origin: Default::default(), from: Default::default(), to, strips: vec![], root, thumbs: vec![],
                device: st.device.clone(), _keep: None, t, home, cover, restore: false, landed: None };
            SetLayeredWindowAttributes(over, COLORREF(0), 255, LWA_ALPHA)?;
            let probe = DwmRegisterThumbnail(over, win)?;
            let size = DwmQueryThumbnailSourceSize(probe);
            let _ = DwmUnregisterThumbnail(probe);
            let size = size?;
            f.from = if cover { bounds(win).ok_or_else(no)? } else { place_of(win, size) };
            if size.cx < 80 || size.cy < 60 || !allowed(win, f.from) { return Err(no()); }
            let (all, r) = (st.comp.CreateContainerVisual()?, f.from);
            let icon = RECT { left: (f.to.0 - f.to.2) as i32 - 1, top: f.to.1 as i32 - 1, right: (f.to.0 + f.to.2) as i32 + 1, bottom: f.to.1 as i32 + 1 };
            let (mut area, m) = (r, monitor(r).rcWork);
            if cover { area = union(r, RECT { left: (r.left - SHADOW).max(m.left), top: (r.top - SHADOW).max(m.top), right: (r.right + SHADOW).min(m.right), bottom: (r.bottom + SHADOW).min(m.bottom) }); }
            let room = union(area, icon);
            f.origin = POINT { x: room.left, y: room.top };
            if cover {
                for (w, r) in behind(win, area).ok_or_else(no)? {
                    let c = RECT { left: r.left.max(area.left), top: r.top.max(area.top), right: r.right.min(area.right), bottom: r.bottom.min(area.bottom) };
                    let p = st.picture(over, w, shift(c, r.left, r.top), &mut f.thumbs)?;
                    p.SetOffset(Vector3 { X: (c.left - room.left) as f32, Y: (c.top - room.top) as f32, Z: 0.0 })?;
                    all.Children()?.InsertAtTop(&p)?;
                }
            }
            let (w, whole) = (size.cx as f32, RECT { left: 0, top: 0, right: size.cx, bottom: size.cy });
            let source = st.picture(over, win, whole, &mut f.thumbs)?;
            f.root.SetBorderMode(CompositionBorderMode::Soft)?; // smooth slanted edges
            #[cfg(test)]
            let strips = std::env::var("FX_STRIPS").map_or(strips, |s| s.parse().unwrap());
            for i in 0..strips {
                let (top, bottom) = (i * size.cy / strips, (i + 1) * size.cy / strips);
                // A surface for each: if they shared one, Windows would draw the whole window again for every strip.
                let (sprite, slice, part) = (st.comp.CreateSpriteVisual()?, st.comp.CreateVisualSurface()?, Vector2 { X: w, Y: (bottom - top) as f32 });
                slice.SetSourceVisual(&source)?;
                slice.SetSourceOffset(Vector2 { X: 0.0, Y: top as f32 })?;
                slice.SetSourceSize(part)?;
                sprite.SetBrush(&st.comp.CreateSurfaceBrushWithSurface(&slice)?)?;
                sprite.SetSize(part)?;
                f.root.Children()?.InsertAtTop(&sprite)?;
                f.strips.push(Strip { sprite, top, bottom });
            }
            all.Children()?.InsertAtTop(&f.root)?;
            let target = st.comp.cast::<ICompositorDesktopInterop>()?.CreateDesktopWindowTarget(over, true)?;
            target.SetRoot(&all)?;
            f._keep = Some((target, source));
            f.draw()?;
            // Just below the lowest always-on-top window: over the apps, behind the dock.
            SetWindowPos(over, lowest_topmost(over).or(Some(HWND_TOPMOST)), room.left, room.top, room.right - room.left, room.bottom - room.top, SWP_NOACTIVATE | SWP_SHOWWINDOW)?;
            Ok(f)
        }
    }

    fn draw(&self) -> Result<()> {
        let r = self.from;
        let (b, h, w) = ((r.left as f32, r.top as f32, r.right as f32, r.bottom as f32), (r.bottom - r.top) as f32, (r.right - r.left) as f32);
        let (ox, oy) = (self.origin.x as f32, self.origin.y as f32);
        self.root.SetOpacity(((1.0 - self.t) / 0.12).clamp(0.0, 1.0))?;
        let line = |row: i32| {
            let (y, left, right) = genie(b, self.to, self.t, row as f32 / h);
            (y.round() - oy, left - ox, right - ox) // whole rows, so no seams
        };
        for s in &self.strips {
            s.sprite.SetTransformMatrix(trapezoid(w, (s.bottom - s.top) as f32, line(s.top), line(s.bottom)))?;
        }
        unsafe { self.device.Commit() }
    }

    /// False once it is over.
    fn step(&mut self, dt: f32) -> bool {
        if !unsafe { IsWindow(Some(self.win)) }.as_bool() { self.restore = false; return false; }
        if let Some(since) = self.landed {
            // Keep the picture up until the real window is there; a hung app never comes.
            let up = !unsafe { IsIconic(self.win) }.as_bool();
            return since.elapsed() < Duration::from_millis(if up { 50 } else { 400 });
        }
        self.t = (self.t + if self.home { dt } else { -dt } / SECONDS).clamp(0.0, 1.0);
        if self.draw().is_err() || (self.home && self.t == 1.0) { return false; }
        if self.t == 0.0 {
            if !self.restore { return false; }
            self.restore = false;
            unsafe { let _ = ShowWindowAsync(self.win, SW_RESTORE); }
            self.landed = Some(Instant::now());
        }
        true
    }
}

fn shift(r: RECT, x: i32, y: i32) -> RECT { RECT { left: r.left - x, top: r.top - y, right: r.right - x, bottom: r.bottom - y } }

fn lowest_topmost(but: HWND) -> Option<HWND> {
    unsafe extern "system" fn each(h: HWND, l: LPARAM) -> BOOL {
        unsafe {
            let (but, last) = &mut *(l.0 as *mut (HWND, Option<HWND>));
            if style(h, GWL_EXSTYLE) & WS_EX_TOPMOST.0 == 0 { return FALSE; } // they all come first
            if h != *but { *last = Some(h); }
            TRUE
        }
    }
    let mut s = (but, None);
    unsafe { let _ = EnumWindows(Some(each), LPARAM(&mut s as *mut _ as isize)); }
    s.1
}

#[derive(Default)]
struct State { stage: Option<Stage>, flights: Vec<Flight>, hooks: [HWINEVENTHOOK; 2], timer: usize }
thread_local!(static STATE: RefCell<State> = Default::default());

impl State {
    fn minimized(&mut self, h: HWND) {
        if let Some(f) = self.flights.iter_mut().find(|f| f.win == h) {
            if f.cover { let (t, to) = (f.t, f.to); self.replace(h, true, false, t, to); }
            else { f.home = true; f.restore = false; f.landed = None; }
            return;
        }
        self.add(h, true, false, 0.0, target(h, None));
    }
    /// On screen already: restored by something else, or just opened.
    fn appeared(&mut self, h: HWND, key: Option<&str>) {
        if let Some(f) = self.flights.iter_mut().find(|f| f.win == h) {
            if f.landed.is_some() || f.cover { return; }
            f.restore = false;
            let (t, to) = (f.t, f.to);
            return self.replace(h, false, true, t, to);
        }
        if self.flights.is_empty() { self.add(h, false, true, 1.0, target(h, key)); }
    }
    fn restore(&mut self, h: HWND) {
        if let Some(f) = self.flights.iter_mut().find(|f| f.win == h) {
            if f.home { f.home = false; f.restore = true; }
        } else if !self.add(h, false, false, 1.0, target(h, None)) {
            unsafe { let _ = ShowWindowAsync(h, SW_RESTORE); }
        } else if let Some(f) = self.flights.last_mut() { f.restore = true; }
    }
    fn make(&mut self, h: HWND, home: bool, cover: bool, t: f32, to: (f32, f32, f32)) -> Option<Flight> {
        if self.stage.is_none() { self.stage = Stage::new().ok(); }
        let f = Flight::new(self.stage.as_ref()?, h, home, cover, t, to, (STRIPS / (self.flights.len() as i32 + 1)).max(8));
        // A lost graphics device (driver update, sleep) fails everything after it: start afresh next time.
        if f.as_ref().is_err_and(|e| e.code() != S_FALSE) { self.stage = None; }
        f.ok()
    }
    fn add(&mut self, h: HWND, home: bool, cover: bool, t: f32, to: (f32, f32, f32)) -> bool {
        if self.flights.len() >= MOST { return false; }
        let f = self.make(h, home, cover, t, to);
        self.flights.extend(f);
        self.flights.last().is_some_and(|f| f.win == h)
    }
    /// Put the new one up before taking the old one down, or the window would show through for a frame.
    fn replace(&mut self, h: HWND, home: bool, cover: bool, t: f32, to: (f32, f32, f32)) {
        let f = self.make(h, home, cover, t, to);
        self.flights.retain(|f| f.win != h);
        self.flights.extend(f);
    }
    fn stop_waiting(&mut self) {
        unsafe {
            for h in std::mem::take(&mut self.hooks) { if !h.is_invalid() { let _ = UnhookWinEvent(h); } }
            if self.timer != 0 { let _ = KillTimer(None, std::mem::take(&mut self.timer)); }
        }
        shared(|s| s.opening = None);
    }
    /// Listening for new windows is noisy, so only do it while an app is starting.
    fn wait_for_window(&mut self) {
        let key = shared(|s| s.opening.clone());
        self.stop_waiting();
        shared(|s| s.opening = key);
        unsafe {
            self.hooks = [EVENT_OBJECT_SHOW, EVENT_OBJECT_UNCLOAKED].map(|e| SetWinEventHook(e, e, None, Some(on_event), 0, 0, WINEVENT_OUTOFCONTEXT));
            self.timer = SetTimer(None, 0, 15_000, None);
        }
    }
    fn opened(&mut self, h: HWND) {
        let Some(key) = shared(|s| s.opening.clone()) else { return };
        unsafe {
            if GetAncestor(h, GA_ROOT) != h || !IsWindowVisible(h).as_bool() || IsIconic(h).as_bool() { return; }
            if style(h, GWL_STYLE) & WS_CAPTION.0 == 0 || style(h, GWL_EXSTYLE) & WS_EX_TOOLWINDOW.0 != 0 { return; }
        }
        if shared(|s| s.spots.iter().any(|p| p.wins.contains(&(h.0 as isize)))) { return; } // not new
        let Some(exe) = sys::exe_of(h) else { return };
        let mine = if exe.to_lowercase().ends_with("applicationframehost.exe") { sys::windows().iter().any(|w| w.hwnd == h && w.key == key) } else { sys::key_of(&exe) == key };
        if !mine || bounds(h).is_none_or(|r| r.right - r.left < 160 || r.bottom - r.top < 100) { return; }
        let mut cloaked = 0u32;
        unsafe { let _ = DwmGetWindowAttribute(h, DWMWA_CLOAKED, &mut cloaked as *mut _ as _, 4); }
        if cloaked != 0 { return; } // a Store app still loading: we hear again when it appears
        self.stop_waiting();
        self.appeared(h, Some(&key));
    }
    fn step(&mut self, dt: f32) {
        self.flights.retain_mut(|f| f.step(dt));
        // Apps often move or maximize their window just after showing it.
        let moved = self.flights.iter().find(|f| f.cover && !unsafe { IsIconic(f.win) }.as_bool() && bounds(f.win).is_some_and(|r| r != f.from)).map(|f| (f.win, f.t, f.to));
        if let Some((h, t, to)) = moved { self.replace(h, false, true, t, to); }
    }
}

unsafe extern "system" fn on_event(_: HWINEVENTHOOK, event: u32, h: HWND, object: i32, child: i32, _: u32, _: u32) {
    if object != OBJID_WINDOW.0 || child != 0 { return; }
    STATE.with(|s| {
        let Ok(mut s) = s.try_borrow_mut() else { return };
        match event {
            EVENT_SYSTEM_MINIMIZESTART => s.minimized(h),
            EVENT_SYSTEM_MINIMIZEEND => s.appeared(h, None),
            EVENT_OBJECT_SHOW | EVENT_OBJECT_UNCLOAKED => s.opened(h),
            _ => {}
        }
    });
}

fn run() {
    unsafe extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT { unsafe { DefWindowProcW(h, m, w, l) } }
    unsafe {
        let _queue = CreateDispatcherQueueController(DispatcherQueueOptions { dwSize: size_of::<DispatcherQueueOptions>() as u32, threadType: DQTYPE_THREAD_CURRENT, apartmentType: DQTAT_COM_STA });
        STATE.with(|s| s.borrow_mut().stage = Stage::new().ok());
        RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(proc), lpszClassName: w!("desktop_custom_fx"), ..Default::default() });
        SetWinEventHook(EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MINIMIZEEND, None, Some(on_event), 0, 0, WINEVENT_OUTOFCONTEXT);
        let (mut m, mut last) = (MSG::default(), None::<Instant>);
        let _ = PeekMessageW(&mut m, None, 0, 0, PM_NOREMOVE); // makes the message queue, so posts can arrive
        THREAD.store(GetCurrentThreadId(), Relaxed);
        loop {
            while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                if m.message == WM_TIMER && m.hwnd.is_invalid() && STATE.with(|s| s.borrow().timer == m.wParam.0) { STATE.with(|s| s.borrow_mut().stop_waiting()); } else { DispatchMessageW(&m); }
            }
            let (restore, launched) = shared(|s| (std::mem::take(&mut s.restore), std::mem::take(&mut s.launched)));
            STATE.with(|s| {
                let mut s = s.borrow_mut();
                if launched { s.wait_for_window(); }
                for h in restore { s.restore(HWND(h as _)); }
            });
            if STATE.with(|s| s.borrow().flights.is_empty()) { last = None; let _ = WaitMessage(); continue; }
            DCompositionWaitForCompositorClock(None, 50);
            let now = Instant::now();
            let dt = last.replace(now).map_or(1.0 / 60.0, |l| (now - l).as_secs_f32().min(0.05));
            STATE.with(|s| s.borrow_mut().step(dt));
            #[cfg(test)]
            tests::FRAMES.lock().unwrap().push((dt * 1000.0, now.elapsed().as_secs_f32() * 1000.0));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    pub static FRAMES: Mutex<Vec<(f32, f32)>> = Mutex::new(vec![]); // ms between frames, ms of work
    const WIN: Box4 = (2100.0, 200.0, 2986.0, 793.0);
    const ICON: (f32, f32, f32) = (2880.0, 1035.0, 20.0);

    #[test]
    fn flight_starts_as_the_window_and_ends_in_the_icon() {
        for v in [0.0, 0.3, 1.0] {
            assert_eq!(genie(WIN, ICON, 0.0, v), (mix(WIN.1, WIN.3, v), WIN.0, WIN.2));
            let (y, l, r) = genie(WIN, ICON, 1.0, v);
            assert!((y - ICON.1).abs() < 0.01 && (l - 2860.0).abs() < 0.01 && (r - 2900.0).abs() < 0.01);
        }
    }
    #[test]
    fn strips_stay_in_order_and_finite_wherever_the_window_is() {
        for w in [WIN, (1920.0, 28.0, 3840.0, 1080.0), (100.0, 1034.0, 500.0, 1400.0), (0.0, 1100.0, 300.0, 1500.0), (-900.0, -500.0, -100.0, 0.0)] {
            for t in 0..=20 {
                let rows: Vec<_> = (0..=50).map(|v| genie(w, ICON, t as f32 / 20.0, v as f32 / 50.0)).collect();
                assert!(rows.iter().all(|r| r.0.is_finite() && r.2 >= r.1));
                let down = rows[50].0 >= rows[0].0;
                assert!(!down || rows.windows(2).all(|p| p[1].0 >= p[0].0 - 0.01));
            }
        }
    }

    #[test]
    fn strips_land_on_their_corners() {
        let (a, b) = ((100.0, 10.0, 90.0), (130.0, 30.0, 70.0));
        let m = trapezoid(200.0, 50.0, a, b);
        let put = |x: f32, y: f32| { let k = y * m.M24 + m.M44; ((x * m.M11 + y * m.M21 + m.M41) / k, (y * m.M22 + m.M42) / k) };
        for ((x, y), want) in [((0.0, 0.0), (10.0, 100.0)), ((200.0, 0.0), (90.0, 100.0)), ((0.0, 50.0), (30.0, 130.0)), ((200.0, 50.0), (70.0, 130.0))] {
            let got = put(x, y);
            assert!((got.0 - want.0).abs() < 0.01 && (got.1 - want.1).abs() < 0.01, "{got:?} {want:?}");
        }
    }

    // ---- Live tests: cargo test --release live_fx -- --ignored --nocapture --test-threads=1
    // They open their own windows on the last monitor and save every frame Windows shows to %FX_OUT%.
    use crate::gfx::*;
    use std::{process::{Child, Command}, sync::{Arc, atomic::{AtomicBool, Ordering::SeqCst}}, thread::sleep};
    use windows::Win32::Graphics::Dxgi::*;

    fn ms(n: u64) { sleep(Duration::from_millis(n)); }

    unsafe extern "system" fn paint(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        unsafe {
            if m == WM_PAINT && GetWindowTextLengthW(h) != 9 {
                let mut p = PAINTSTRUCT::default();
                let (dc, mut r) = (BeginPaint(h, &mut p), RECT::default());
                let _ = GetClientRect(h, &mut r);
                let back = GetWindowTextLengthW(h) == 11; // "fx backdrop"
                for (i, y) in (0..r.bottom).step_by(40).enumerate() {
                    let c = if back { [0x506050, 0x586858] } else { [0x40a0f0, 0xf0f0f0] }[i % 2];
                    let b = CreateSolidBrush(COLORREF(c));
                    FillRect(dc, &RECT { top: y, bottom: y + 40, ..r }, b);
                    let _ = DeleteObject(b.into());
                    if !back { for x in (10..r.right).step_by(160) { let _ = TextOutW(dc, x, y + 10, &"genie test text".encode_utf16().collect::<Vec<_>>()); } }
                }
                let _ = EndPaint(h, &p);
                return LRESULT(0);
            }
            if m == WM_SIZE && w.0 == SIZE_MINIMIZED as usize && GetWindowTextLengthW(h) == 7 { ms(1500); } // "fx hung"
            if m == WM_DESTROY { PostQuitMessage(0); }
            DefWindowProcW(h, m, w, l)
        }
    }

    /// Not a test: the separate program whose window the live tests use. FX_HOST = title,x,y,w,h
    #[test]
    #[ignore]
    fn host() {
        let Ok(spec) = std::env::var("FX_HOST") else { return };
        let v: Vec<&str> = spec.split(',').collect();
        let n = |i: usize| v[i].parse::<i32>().unwrap();
        unsafe {
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(paint), lpszClassName: w!("fx_host"), ..Default::default() });
            let gpu = v[0] == "fx gpu ok"; // 9 letters: drawn by composition only
            let ex = if gpu { WS_EX_NOREDIRECTIONBITMAP } else { Default::default() };
            let st = if v[0] == "fx backdrop" || v[0] == "fx full screen" { WS_POPUP } else { WS_OVERLAPPEDWINDOW };
            let h = CreateWindowExW(ex, w!("fx_host"), &HSTRING::from(v[0]), st, n(1), n(2), n(3), n(4), None, None, None, None).unwrap();
            if v[0] == "fx private" { SetWindowDisplayAffinity(h, WDA_EXCLUDEFROMCAPTURE).unwrap(); }
            let keep = gpu.then(|| {
                let g = Gfx::new().unwrap();
                let (t, root) = g.attach(h).unwrap();
                for i in 0..12 {
                    let s = g.comp.CreateSpriteVisual().unwrap();
                    s.SetBrush(&g.comp.CreateColorBrushWithColor(rgba(20 * i, 120, 240 - 20 * i, 255)).unwrap()).unwrap();
                    s.SetSize(windows_numerics::Vector2 { X: 60.0, Y: 600.0 }).unwrap();
                    s.SetOffset(windows_numerics::Vector3 { X: i as f32 * 75.0, Y: 0.0, Z: 0.0 }).unwrap();
                    root.Children().unwrap().InsertAtTop(&s).unwrap();
                }
                (g, t, root)
            });
            let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
            let _ = SetWindowPos(h, Some(HWND_TOP), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            let (mut m, t) = (MSG::default(), Instant::now());
            while t.elapsed().as_secs() < 50 { // never outlive a failed test for long
                while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() { if m.message == WM_QUIT { return; } DispatchMessageW(&m); }
                MsgWaitForMultipleObjects(None, false, 200, QS_ALLINPUT);
            }
            drop(keep);
        }
    }

    pub struct Host(pub Child, pub HWND);
    impl Drop for Host { fn drop(&mut self) { let _ = self.0.kill(); let _ = self.0.wait(); } }
    pub fn open(title: &str, r: [i32; 4]) -> Host {
        let c = Command::new(std::env::current_exe().unwrap()).args(["fx::tests::host", "--exact", "--ignored"])
            .env("FX_HOST", format!("{title},{},{},{},{}", r[0], r[1], r[2], r[3])).stdout(std::process::Stdio::null()).spawn().unwrap();
        let t = Instant::now();
        loop {
            if let Ok(h) = unsafe { FindWindowW(w!("fx_host"), &HSTRING::from(title)) } { if unsafe { IsWindowVisible(h) }.as_bool() { return Host(c, h); } }
            assert!(t.elapsed().as_secs() < 5, "{title} did not open");
            ms(2);
        }
    }

    /// Records every frame of the last monitor until stopped, then saves them as half-size raw BGRA.
    pub struct Film(Arc<AtomicBool>, Option<std::thread::JoinHandle<()>>);
    impl Film {
        pub fn roll(name: &str) -> Film {
            let (stop, name) = (Arc::new(AtomicBool::new(false)), name.to_string());
            let (s, ready) = (stop.clone(), Arc::new(AtomicBool::new(false)));
            let r = ready.clone();
            let j = std::thread::spawn(move || unsafe {
                let (mut dev, mut ctx) = (None, None);
                D3D11CreateDevice(None, D3D_DRIVER_TYPE_HARDWARE, HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT, None, D3D11_SDK_VERSION, Some(&mut dev), None, Some(&mut ctx)).unwrap();
                let (dev, ctx) = (dev.unwrap(), ctx.unwrap());
                let ad = dev.cast::<IDXGIDevice>().unwrap().GetAdapter().unwrap();
                let want = sys::monitors()[std::env::var("FX_MON").map_or(1, |m| m.parse().unwrap())];
                let out = (0..).map_while(|i| ad.EnumOutputs(i).ok()).find(|o| o.GetDesc().unwrap().DesktopCoordinates == want).unwrap();
                let dup = out.cast::<IDXGIOutput1>().unwrap().DuplicateOutput(&dev).unwrap();
                let (light, mut lights) = (std::env::var("FX_LIGHT").is_ok(), vec![]);
                let (mut shots, t0) = (vec![], Instant::now());
                r.store(true, SeqCst);
                while !s.load(SeqCst) && shots.len() < 70 {
                    let (mut info, mut res) = (DXGI_OUTDUPL_FRAME_INFO::default(), None);
                    if dup.AcquireNextFrame(50, &mut info, &mut res).is_err() { continue; }
                    if light { if info.LastPresentTime != 0 { lights.push(t0.elapsed().as_secs_f32() * 1000.0); } dup.ReleaseFrame().unwrap(); continue; }
                    if info.LastPresentTime != 0 {
                        let tex: ID3D11Texture2D = res.unwrap().cast().unwrap();
                        let mut d = D3D11_TEXTURE2D_DESC::default();
                        tex.GetDesc(&mut d);
                        d = D3D11_TEXTURE2D_DESC { Usage: D3D11_USAGE_STAGING, BindFlags: 0, CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32, MiscFlags: 0, ..d };
                        let mut copy = None;
                        dev.CreateTexture2D(&d, None, Some(&mut copy)).unwrap();
                        ctx.CopyResource(copy.as_ref().unwrap(), &tex);
                        shots.push((t0.elapsed().as_secs_f32() * 1000.0, info.AccumulatedFrames, copy.unwrap()));
                    }
                    dup.ReleaseFrame().unwrap();
                }
                if light {
                    let gaps: Vec<i32> = lights.windows(2).map(|w| (w[1] - w[0]).round() as i32).collect();
                    println!("{name}: {} screen frames, gaps {gaps:?}", lights.len());
                }
                let Ok(dir) = std::env::var("FX_OUT") else { return };
                for (i, (t, missed, c)) in shots.iter().enumerate() {
                    let mut m = D3D11_MAPPED_SUBRESOURCE::default();
                    ctx.Map(c, 0, D3D11_MAP_READ, 0, Some(&mut m)).unwrap();
                    let mut px = vec![0u8; 1920 * 1080 * 4];
                    for y in 0..1080 { std::ptr::copy_nonoverlapping((m.pData as *const u8).add(y * m.RowPitch as usize), px.as_mut_ptr().add(y * 7680), 7680); }
                    std::fs::write(format!("{dir}/{name}_{i:02}_{t:.0}ms_{missed}.raw"), px).unwrap();
                }
            });
            while !ready.load(SeqCst) { ms(2); }
            ms(60);
            Film(stop, Some(j))
        }
    }
    impl Drop for Film { fn drop(&mut self) { self.0.store(true, SeqCst); let _ = self.1.take().unwrap().join(); } }

    fn overlays() -> usize {
        unsafe extern "system" fn each(h: HWND, l: LPARAM) -> BOOL {
            let mut b = [0u16; 32];
            let n = unsafe { GetClassNameW(h, &mut b) };
            if String::from_utf16_lossy(&b[..n as usize]) == "desktop_custom_fx" { unsafe { *(l.0 as *mut usize) += 1; } }
            TRUE
        }
        let mut n = 0usize;
        unsafe { let _ = EnumWindows(Some(each), LPARAM(&mut n as *mut _ as isize)); }
        n
    }
    fn times(what: &str) {
        let f = FRAMES.lock().unwrap().split_off(0);
        if f.is_empty() { println!("{what}: no frames"); return; }
        let mut gap: Vec<f32> = f.iter().skip(1).map(|f| f.0).collect();
        gap.sort_by(f32::total_cmp);
        let work = f.iter().map(|f| f.1);
        println!("{what}: {} frames, interval median {:.1} max {:.1} ms, work mean {:.1} max {:.1} ms", f.len(), gap.get(gap.len() / 2).unwrap_or(&0.0), gap.last().unwrap_or(&0.0),
            work.clone().sum::<f32>() / f.len() as f32, work.fold(0.0, f32::max));
    }
    fn ready() {
        if THREAD.load(Relaxed) == 0 { start(); while THREAD.load(Relaxed) == 0 { ms(1); } }
    }
    fn icon(wins: &[HWND]) { aim(vec![Spot { key: "test".into(), wins: wins.iter().map(|h| h.0 as isize).collect(), x: 2980.0, y: 1035.0, size: 48.0 }], (2880.0, 1078.0)); }
    fn minimize(h: HWND) { unsafe { let _ = ShowWindowAsync(h, SW_MINIMIZE); } }
    fn done() -> bool { let t = Instant::now(); while overlays() > 0 { if t.elapsed().as_secs() > 2 { return false; } ms(5); } true }

    #[test]
    #[ignore]
    fn live_fx() {
        ready();
        let only = std::env::var("FX_ONLY").unwrap_or_default();
        let _back = open("fx backdrop", [1920, 28, 1920, 1052]);
        ms(200);
        for (name, title, at) in [("gdi", "fx classic window", [2100, 200, 900, 600]), ("gpu", "fx gpu ok", [2100, 200, 900, 600]), ("max", "fx classic window", [2100, 200, 900, 600])] {
            if !only.is_empty() && only != name { continue; }
            let w = open(title, at);
            icon(&[w.1]);
            if name == "max" { unsafe { let _ = ShowWindowAsync(w.1, SW_MAXIMIZE); } }
            ms(300);
            note(w.1);
            FRAMES.lock().unwrap().clear();
            { let _f = Film::roll(&format!("{name}_min")); minimize(w.1); ms(100); assert_eq!(overlays(), 1); ms(400); assert!(done()); }
            times(&format!("{name} minimize"));
            { let _f = Film::roll(&format!("{name}_restore")); assert!(restore(w.1)); ms(100); assert!(unsafe { IsIconic(w.1) }.as_bool()); ms(500); assert!(done() && !unsafe { IsIconic(w.1) }.as_bool()); }
            times(&format!("{name} restore"));
            minimize(w.1); ms(600); FRAMES.lock().unwrap().clear();
            { let _f = Film::roll(&format!("{name}_outside")); unsafe { let _ = ShowWindowAsync(w.1, SW_RESTORE); } ms(600); assert!(done()); }
            times(&format!("{name} restored by something else"));
        }
    }

    fn back(h: HWND) { unsafe { let _ = ShowWindowAsync(h, SW_RESTORE); } }
    fn iconic(h: HWND) -> bool { unsafe { IsIconic(h) }.as_bool() }

    #[test]
    #[ignore]
    fn live_fx_cases() {
        ready();
        let _back = open("fx backdrop", [1920, 28, 1920, 1052]);
        ms(200);
        let at = [2100, 200, 900, 600];
        {
            let w = open("fx turned round", at);
            icon(&[w.1]); ms(300); note(w.1);
            let _f = Film::roll("turn");
            minimize(w.1); ms(160); assert!(restore(w.1)); ms(100); assert_eq!(overlays(), 1); ms(500); assert!(done() && !iconic(w.1), "restore during minimize");
            minimize(w.1); ms(160); back(w.1); ms(600); assert!(done() && !iconic(w.1), "outside restore during minimize");
            minimize(w.1); ms(600); back(w.1); ms(160); assert_eq!(overlays(), 1); minimize(w.1); ms(600); assert!(done() && iconic(w.1), "minimize during outside restore");
            assert!(restore(w.1)); ms(150); back(w.1); ms(700); assert!(done() && !iconic(w.1), "outside restore during ours");
        }
        {
            let mut w = open("fx closed early", at);
            icon(&[w.1]); ms(300);
            minimize(w.1); ms(120); assert_eq!(overlays(), 1); w.0.kill().unwrap(); ms(60); assert_eq!(overlays(), 0, "window closed");
        }
        {
            let w = open("fx hung", at);
            icon(&[w.1]); ms(300);
            minimize(w.1); ms(700); assert!(iconic(w.1) && restore(w.1));
            ms(150); assert_eq!(overlays(), 1); ms(650); assert!(iconic(w.1)); assert_eq!(overlays(), 0, "hung app holds the picture up");
            ms(900); assert!(!iconic(w.1), "hung app restores once it wakes");
        }
        for (title, at) in [("fx private", at), ("fx full screen", [1920, 0, 1920, 1080])] {
            let w = open(title, at);
            icon(&[w.1]); ms(300); note(w.1);
            minimize(w.1); ms(100); assert!(iconic(w.1)); assert_eq!(overlays(), 0, "{title} must not fly");
            assert!(restore(w.1)); ms(100); assert!(!iconic(w.1) && overlays() == 0, "{title} is restored at once");
        }
        {
            let ws: Vec<Host> = (0..4).map(|i| open(&format!("fx several {i}"), [1960 + 300 * i, 100 + 90 * i, 800, 500])).collect();
            icon(&ws.iter().map(|w| w.1).collect::<Vec<_>>()); ms(300);
            for w in &ws { note(w.1); }
            FRAMES.lock().unwrap().clear();
            { let _f = Film::roll("several"); for w in &ws { minimize(w.1); } ms(600); assert!(done()); }
            times("four at once");
        }
        {
            let w = open("fx other monitor", at);
            aim(vec![Spot { key: "t".into(), wins: vec![w.1.0 as isize], x: 1000.0, y: 1035.0, size: 48.0 }], (960.0, 1078.0)); ms(300); note(w.1);
            FRAMES.lock().unwrap().clear();
            { let _f = Film::roll("across"); minimize(w.1); ms(600); assert!(done()); }
            times("to the other monitor");
        }
        {
            let _below = open("fx below", [2000, 120, 700, 500]);
            let w = open("fx covering", [2200, 260, 900, 600]);
            aim(vec![Spot { key: "t".into(), wins: vec![w.1.0 as isize], x: 1000.0, y: 1035.0, size: 48.0 }], (960.0, 1078.0)); ms(300); note(w.1);
            minimize(w.1); ms(700);
            let _f = Film::roll("cover"); back(w.1); ms(120); assert_eq!(overlays(), 1, "outside restore, dock on the other monitor"); ms(600); assert!(done());
        }
        aim(vec![], (2880.0, 1078.0));
        let w = open("fx without an icon", at);
        ms(300);
        { let _f = Film::roll("noicon"); minimize(w.1); ms(600); assert!(done()); }
    }

    /// Opens FX_APP (default: our own test window) the way the dock does.
    #[test]
    #[ignore]
    fn live_fx_open() {
        ready();
        let _back = open("fx backdrop", [1920, 28, 1920, 1052]);
        ms(200);
        let app = std::env::var("FX_APP").ok();
        let key = sys::key_of(&app.clone().unwrap_or_else(|| std::env::current_exe().unwrap().to_string_lossy().into()));
        aim(vec![Spot { key: key.clone(), wins: vec![], x: if std::env::var("FX_MON").is_ok() { 960.0 } else { 2880.0 }, y: 1035.0, size: 48.0 }], (2880.0, 1078.0));
        FRAMES.lock().unwrap().clear();
        let film = Film::roll("open");
        opening(&key);
        if let Some(a) = app {
            sys::launch(&a);
            ms(2500);
            drop(film);
            for w in sys::windows().iter().filter(|w| w.key == key) { println!("closing {}", sys::text_of(w.hwnd)); unsafe { let _ = PostMessageW(Some(w.hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)); } }
        } else { let _w = open("fx classic window", [2100, 200, 900, 600]); ms(700); drop(film); }
        times("open");
        assert!(done());
    }

    /// The real dock code, in a window of its own, tells us where its icons are; and being idle costs nothing.
    #[test]
    #[ignore]
    fn live_fx_dock() {
        unsafe extern "system" fn plain(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT { unsafe { DefWindowProcW(h, m, w, l) } }
        use crate::dock::{Dock, H};
        ready();
        let _back = open("fx backdrop", [1920, 28, 1920, 1052]);
        let g = Gfx::new().unwrap();
        unsafe {
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(plain), lpszClassName: w!("fx_dock"), ..Default::default() });
            let h = CreateWindowExW(WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP, w!("fx_dock"), w!(""), WS_POPUP, 1920, 1080 - H as i32, 1920, H as i32, None, None, None, None).unwrap();
            let pins: Vec<(String, String)> = ["explorer.exe", "notepad.exe", "regedit.exe"].map(|p| (format!("C:\\Windows\\{p}"), p.to_string())).into();
            let d = Dock::new(&g, h, 1920.0, &pins).unwrap();
            let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
            let w = open("fx into the dock", [2100, 200, 900, 600]);
            d.refresh(&g, &sys::windows()).unwrap();
            let pump = |n: u64| { let (t, mut m) = (Instant::now(), MSG::default()); while t.elapsed().as_millis() < n as u128 { while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() { DispatchMessageW(&m); } let _ = d.step(&g, 0.016); ms(10); } };
            pump(900);
            note(w.1);
            let (x, y, half) = target(w.1, None);
            println!("icon at {x},{y} half {half}");
            assert!(x > 2400.0 && x < 3360.0 && y > 1020.0 && y < 1050.0 && half > 15.0);
            { let _f = Film::roll("dock"); minimize(w.1); pump(600); assert!(done()); }
            sys::focus(w.1); // the path a click takes
            pump(900);
            assert!(done() && !iconic(w.1));
            println!("restored window has the focus: {}", GetForegroundWindow() == w.1);
            drop(w);
            let cpu = || { let (mut a, mut b, mut k, mut u) = Default::default(); windows::Win32::System::Threading::GetProcessTimes(windows::Win32::System::Threading::GetCurrentProcess(), &mut a, &mut b, &mut k, &mut u).unwrap(); (k.dwLowDateTime as u64 + u.dwLowDateTime as u64) / 10_000 };
            pump(300);
            let n = FRAMES.lock().unwrap().len();
            let before = cpu(); ms(5000);
            println!("idle for 5 s: {} ms of CPU, {} frames", cpu() - before, FRAMES.lock().unwrap().len() - n);
            let _ = DestroyWindow(h);
        }
    }
}
