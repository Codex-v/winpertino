//! Top menu bar: Start mark, active app, CPU, volume, clock, power.
use crate::{gfx::*, net, sys, tray::Tray};
use std::cell::{Cell, RefCell};
use windows::{UI::Composition::{Desktop::DesktopWindowTarget, SpriteVisual}, Win32::{Foundation::*, Graphics::Direct2D::{Common::*, *}, UI::WindowsAndMessaging::{PostMessageW, WM_APP, WM_LBUTTONUP, WM_RBUTTONUP}}, core::*};
use windows_numerics::Vector2;

pub const H: f32 = 28.0;
pub const WM_PANEL: u32 = WM_APP + 3; // volume clicked: toggle Control Center
const UI: PCWSTR = w!("Segoe UI Variable Text");
const ICON: f32 = 18.0;
macro_rules! icon { ($n:literal) => { include_str!(concat!("../icons/", $n, ".svg")) } }

#[derive(Clone, Copy, PartialEq)]
enum Act { Start, Cpu, Offline, Volume, Clock, Power, Arrow, Menu(usize), Tray(isize, u32) }

pub struct Bar {
    pub hwnd: HWND,
    width: f32,
    text: SpriteVisual,
    shown: RefCell<Vec<String>>,
    hits: RefCell<Vec<(f32, f32, Act)>>,
    load: Cell<u32>,
    volume: Cell<Option<u32>>,
    pub open: Cell<Option<usize>>, // the menu that is showing; 0 is the app's name
    icon: RefCell<(String, Option<(u32, u32, Vec<u8>)>)>, // of the app in front, and which app that is
    _glass: Glass,
    _target: DesktopWindowTarget,
}

impl Bar {
    pub fn new(g: &Gfx, hwnd: HWND, width: f32) -> Result<Bar> {
        let (target, root) = g.attach(hwnd)?;
        let glass = g.glass(0.0, 170)?;
        glass.resize(width, H)?;
        root.Children()?.InsertAtTop(&glass.root)?;
        let text = g.comp.CreateSpriteVisual()?;
        text.SetSize(Vector2 { X: width, Y: H })?;
        root.Children()?.InsertAtTop(&text)?;
        Ok(Bar { hwnd, width, text, shown: Default::default(), hits: Default::default(),
            load: Cell::new(0), volume: Cell::new(None), open: Cell::new(None), icon: Default::default(), _glass: glass, _target: target })
    }

    /// Once a second.
    pub fn tick(&self, load: u32, volume: Option<u32>) {
        self.load.set(load);
        self.volume.set(volume);
    }

    /// Redraw, but only when something on the bar changed.
    pub fn update(&self, g: &Gfx, app: &str, target: &str, title: &str, menus: &[String], tray: &Tray) -> Result<()> {
        let (vol, offline) = (self.volume.get(), net::offline());
        let speaker = match vol { None | Some(0) => icon!("vol_mute"), Some(1..=50) => icon!("vol_mid"), _ => icon!("vol_high") };
        let now = vec![app.to_string(), title.to_string(), format!("{}%", self.load.get()), speaker.to_string(),
            vol.map_or("\u{2013}".into(), |v| format!("{v}%")), sys::clock(), tray.revision.get().to_string(), offline.to_string(), menus.join("\n"), format!("{:?}", self.open.get()), target.to_string()];
        if *self.shown.borrow() == now { return Ok(()); }
        if self.icon.borrow().0 != target {
            self.icon.replace((target.into(), if target.is_empty() { None } else { icon_pixels(target).ok() }));
        }
        let face = self.icon.borrow();
        let mut hits = vec![];
        let brush = g.draw(self.width, H, |dc| unsafe {
            dc.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE); // ClearType fringes on glass
            let ink = |a: f32| dc.CreateSolidColorBrush(&D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a }, None);
            let (white, soft) = (ink(0.96)?, ink(0.78)?);
            let mut base = Default::default();
            dc.GetTransform(&mut base);
            let put = |s: &str, font: PCWSTR, size: f32, bold: bool, max: f32, x: f32, right: bool, b: &ID2D1SolidColorBrush| -> Result<f32> {
                let (l, w) = g.text(s, font, size, bold, max)?;
                let mut m = Default::default();
                l.GetMetrics(&mut m)?;
                dc.DrawTextLayout(Vector2 { X: if right { x - w } else { x }, Y: ((H - m.height) / 2.0).round() }, &l, b, D2D1_DRAW_TEXT_OPTIONS_CLIP);
                Ok(w)
            };
            // right side, laid out from the edge inwards
            let mut x = self.width - 14.0;
            let iy = ((H - ICON) / 2.0).round();
            let mut right = |text: &str, svg: &str, act: Act| -> Result<()> {
                let end = x;
                if text.ends_with('%') { // fixed width, so a changing number doesn't push its neighbours around
                    put(text, UI, 13.0, false, 300.0, x, true, &white)?;
                    x -= g.text("100%", UI, 13.0, false, 300.0)?.1.ceil();
                } else if !text.is_empty() { x -= put(text, UI, 13.0, false, 300.0, x, true, &white)?.ceil(); }
                if !svg.is_empty() {
                    x = (x - ICON - if text.is_empty() { 0.0 } else { 5.0 }).floor(); // whole pixels keep icons sharp
                    Gfx::svg(dc, svg, x, iy, ICON)?;
                }
                hits.push((x - 9.0, end + 9.0, act));
                x -= 18.0;
                Ok(())
            };
            right("", icon!("power"), Act::Power)?;
            right(&now[5], "", Act::Clock)?;
            right(&now[4], speaker, Act::Volume)?;
            right(&now[2], icon!("cpu"), Act::Cpu)?;
            if offline { right("", icon!("offline"), Act::Offline)?; }
            let (icons, tucked) = tray.visible();
            x += 2.0;
            for (owner, id, p) in icons.iter().rev() {
                x -= 16.0;
                Gfx::bitmap(dc, p.w, p.h, &p.bits, x, 6.0, 16.0)?;
                hits.push((x - 4.0, x + 20.0, Act::Tray(*owner, *id)));
                x -= 8.0;
            }
            x -= 10.0;
            Gfx::svg(dc, if tucked && !tray.open.get() { icon!("arrow_left") } else { icon!("arrow_right") }, x - 4.0, iy, ICON)?;
            hits.push((x - 8.0, x + 14.0, Act::Arrow));
            let limit = x - 20.0;
            Gfx::svg(dc, icon!("mark"), 14.0, iy, ICON)?;
            hits.push((0.0, 14.0 + ICON + 8.0, Act::Start));
            let mut lx = 14.0 + ICON + 14.0;
            let mut from = lx - 9.0; // the icon and the name open the same menu
            if let Some((w, h, bits)) = &face.1 {
                Gfx::bitmap(dc, *w, *h, bits, lx, iy, ICON)?;
                lx += ICON + 6.0;
            }
            // ponytail: titles that don't fit are left out; add a "more" menu if a screen is ever that narrow
            for (n, s) in std::iter::once(app).chain(menus.iter().map(String::as_str)).enumerate() {
                let w = g.text(s, UI, 13.0, n == 0, 260.0)?.1.ceil();
                if n > 0 && lx + w > limit { break; }
                if self.open.get() == Some(n) {
                    let rect = D2D_RECT_F { left: from, top: 3.0, right: lx + w + 9.0, bottom: H - 3.0 };
                    dc.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect, radiusX: 5.0, radiusY: 5.0 }, &ink(0.2)?);
                }
                put(s, UI, 13.0, n == 0, 260.0, lx, false, &white)?;
                if !menus.is_empty() { hits.push((from, lx + w + 9.0, Act::Menu(n))); }
                lx += w + 18.0;
                from = lx - 9.0;
            }
            if now[1] != now[0] { put(&now[1], UI, 13.0, false, (limit - lx).clamp(1.0, 620.0), lx, false, &soft)?; }
            Ok(())
        })?;
        self.text.SetBrush(&brush)?;
        self.hits.replace(hits);
        self.shown.replace(now);
        Ok(())
    }

    fn at(&self, x: f32) -> Option<Act> {
        self.hits.borrow().iter().find(|h| x >= h.0 && x < h.1).map(|h| h.2)
    }

    /// The menu title under the cursor, and where one starts.
    pub fn title_at(&self, x: f32) -> Option<usize> { match self.at(x) { Some(Act::Menu(n)) => Some(n), _ => None } }
    pub fn title_x(&self, n: usize) -> f32 { self.hits.borrow().iter().find(|h| h.2 == Act::Menu(n)).map_or(0.0, |h| h.0) }

    /// What is under the cursor, in words, and the middle of it.
    pub fn describe(&self, x: f32, tray: &Tray) -> Option<(String, f32)> {
        let (a, b, act) = *self.hits.borrow().iter().find(|h| x >= h.0 && x < h.1)?;
        let text = match act {
            Act::Start => "Start".into(),
            Act::Cpu => "CPU use, click for Task Manager".into(),
            Act::Offline => "No internet connection".into(),
            Act::Volume => "Control Center, scroll for volume".into(),
            Act::Clock => "Notifications and calendar".into(),
            Act::Power => "Power".into(),
            Act::Arrow => "Hidden icons, right-click to choose".into(),
            Act::Tray(owner, id) => tray.tip(owner, id)?,
            Act::Menu(_) => return None,
        };
        Some((text, (a + b) / 2.0))
    }

    /// Mouse buttons. Tray icons get every event; the bar's own items act on a left click.
    pub fn mouse(&self, x: f32, msg: u32, tray: &Tray) {
        match self.at(x) {
            Some(Act::Tray(owner, id)) => tray.mouse(owner, id, msg),
            Some(Act::Arrow) if msg == WM_RBUTTONUP || (msg == WM_LBUTTONUP && !tray.visible().1) => tray.manage(),
            Some(Act::Arrow) if msg == WM_LBUTTONUP => { tray.open.set(!tray.open.get()); tray.revision.set(tray.revision.get().wrapping_add(1)); }
            _ if msg == WM_LBUTTONUP => self.click(x),
            _ => {}
        }
    }

    fn click(&self, x: f32) {
        match self.at(x) {
            Some(Act::Start) => sys::win_key(self.hwnd, &[]),
            Some(Act::Cpu) => sys::launch("taskmgr.exe"),
            Some(Act::Offline) => sys::launch("ms-settings:network-status"),
            Some(Act::Volume) => unsafe { let _ = PostMessageW(Some(self.hwnd), WM_PANEL, WPARAM(0), LPARAM(0)); },
            Some(Act::Clock) => sys::win_key(self.hwnd, &[b'N' as u16]),
            Some(Act::Power) => sys::power(self.hwnd),
            _ => {}
        }
    }

    pub fn wheel(&self, x: f32, up: bool) {
        if self.at(x) == Some(Act::Volume) {
            let now = sys::volume().unwrap_or(0) as f32 / 100.0;
            sys::set_volume(now + if up { 0.02 } else { -0.02 });
            self.volume.set(sys::volume());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::WindowsAndMessaging::*;
    /// Shows a bar with the warning on the last monitor: cargo test live_offline -- --ignored
    #[test]
    #[ignore]
    fn live_offline() {
        unsafe extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT { unsafe { DefWindowProcW(h, m, w, l) } }
        unsafe {
            let g = Gfx::new().unwrap();
            let cls = w!("desktop_custom_bar_test");
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(proc), lpszClassName: cls, ..Default::default() });
            let s = *sys::monitors().last().unwrap();
            let h = CreateWindowExW(WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP, cls, w!("t"), WS_POPUP, s.left + 200, s.top + 300, 900, H as i32, None, None, None, None).unwrap();
            let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
            let tray = Tray::new(h, h, "no such file".into());
            let bar = Bar::new(&g, h, 900.0).unwrap();
            bar.tick(7, Some(40));
            let warned = || bar.hits.borrow().iter().find(|h| h.2 == Act::Offline).map(|h| (h.0 + h.1) / 2.0);
            net::pretend(false);
            bar.update(&g, "Test", "", "", &[], &tray).unwrap();
            assert_eq!(warned(), None);
            net::pretend(true);
            bar.update(&g, "Test", "", "", &[], &tray).unwrap();
            let x = warned().unwrap();
            assert_eq!(bar.describe(x, &tray).unwrap(), ("No internet connection".into(), x));
            let (t, mut m) = (std::time::Instant::now(), MSG::default());
            while t.elapsed().as_secs() < 6 {
                while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() { DispatchMessageW(&m); }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            net::pretend(false);
            bar.update(&g, "Test", "", "", &[], &tray).unwrap();
            assert_eq!(warned(), None);
        }
    }
}
