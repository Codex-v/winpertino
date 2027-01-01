//! Control Center: everything from the Windows quick settings, in one glass panel.
use crate::{gfx::*, sys};
use std::{cell::Cell, sync::mpsc::{Sender, channel}};
use windows::{
    Devices::Radios::*,
    Foundation::TimeSpan,
    UI::Composition::{Desktop::DesktopWindowTarget, *},
    Win32::{Devices::Display::*, Foundation::*, Graphics::{Direct2D::{Common::*, *}, Gdi::*}, System::Com::*, UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*}},
    core::*,
};
use windows_numerics::Vector2;

pub const W: f32 = 392.0;
const WM_RADIOS: u32 = WM_APP + 4; // wParam: radio states from their worker thread
const WM_BRIGHT: u32 = WM_APP + 5; // wParam: brightness percent + 1, or 0 if the monitor can't be controlled
const KINDS: [RadioKind; 2] = [RadioKind::WiFi, RadioKind::Bluetooth];
const KNOB: f32 = 24.0; // slider height, also the round end of its fill
const TX: f32 = 26.0; // slider left edge and width
const TW: f32 = W - 52.0;

macro_rules! icon { ($n:literal) => { include_str!(concat!("../icons/", $n, ".svg")) } }

#[derive(Clone, Copy)]
enum Do { Page(&'static str), Keys(&'static [u16]) }

/// Windows gives apps no switch for these, so each opens its settings page or Windows shortcut.
const TILES: [(&str, &str, Do); 10] = [
    ("Airplane", icon!("airplane"), Do::Page("ms-settings:network-airplanemode")),
    ("Hotspot", icon!("hotspot"), Do::Page("ms-settings:network-mobilehotspot")),
    ("Energy", icon!("energy"), Do::Page("ms-settings:powersleep")),
    ("Night light", icon!("night"), Do::Page("ms-settings:nightlight")),
    ("Focus", icon!("focus"), Do::Page("ms-settings:notifications")),
    ("Accessibility", icon!("access"), Do::Page("ms-settings:easeofaccess")),
    ("Cast", icon!("cast"), Do::Keys(&[b'K' as u16])),
    ("Project", icon!("project"), Do::Keys(&[b'P' as u16])),
    ("Nearby", icon!("nearby"), Do::Page("ms-settings:crossdevice")),
    ("Captions", icon!("captions"), Do::Keys(&[VK_CONTROL.0, b'L' as u16])),
];

#[derive(Clone, Copy, PartialEq)]
enum State { Missing, Off, On }
#[derive(Clone, Copy, PartialEq, Debug)]
enum Hit { Radio(usize), Tile(usize), Light, Sound, Settings }

/// Corner and size of each part. Brightness only takes space when the monitor supports it.
fn tile_at(n: usize) -> (f32, f32, f32, f32) { (12.0 + (n % 5) as f32 * 75.2, 88.0 + (n / 5) as f32 * 68.0, 67.2, 60.0) }
fn sound_y(light: bool) -> f32 { if light { 300.0 } else { 224.0 } }
fn height(light: bool) -> f32 { sound_y(light) + 64.0 + 44.0 }

fn hit(x: f32, y: f32, light: bool) -> Option<Hit> {
    let inside = |r: (f32, f32, f32, f32)| x >= r.0 && x < r.0 + r.2 && y >= r.1 && y < r.1 + r.3;
    let half = (W - 32.0) / 2.0;
    if inside((12.0, 12.0, half, 64.0)) { return Some(Hit::Radio(0)); }
    if inside((20.0 + half, 12.0, half, 64.0)) { return Some(Hit::Radio(1)); }
    if let Some(n) = (0..TILES.len()).find(|n| inside(tile_at(*n))) { return Some(Hit::Tile(n)); }
    if light && inside((12.0, 224.0, W - 24.0, 64.0)) { return Some(Hit::Light); }
    if inside((12.0, sound_y(light), W - 24.0, 64.0)) { return Some(Hit::Sound); }
    (y >= sound_y(light) + 68.0 && x > W - 130.0).then_some(Hit::Settings)
}

/// Slider position to percent; the round end of the fill sits under the cursor.
fn percent(x: f32) -> u32 { (((x - TX - KNOB / 2.0) / (TW - KNOB)).clamp(0.0, 1.0) * 100.0).round() as u32 }

pub struct Panel {
    pub hwnd: HWND, root: ContainerVisual, face: SpriteVisual, fade: ScalarKeyFrameAnimation, glass: Glass,
    radios: Cell<[State; 2]>, volume: Cell<Option<u32>>, light: Cell<Option<u32>>, drag: Cell<Option<Hit>>,
    monitor: Sender<Option<u32>>, _target: DesktopWindowTarget,
}

/// Read both radios, switching one first if asked. Slow, so it runs on its own thread.
fn radios(hwnd: HWND, switch: Option<(usize, bool)>) {
    let hwnd = hwnd.0 as isize;
    std::thread::spawn(move || {
        let read = || -> Result<[State; 2]> {
            unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok()?; }
            let mut found = [State::Missing; 2];
            if let Some((n, on)) = switch {
                Radio::RequestAccessAsync()?.join()?;
                for r in Radio::GetRadiosAsync()?.join()? {
                    if r.Kind()? == KINDS[n] { r.SetStateAsync(if on { RadioState::On } else { RadioState::Off })?.join()?; }
                }
            }
            for r in Radio::GetRadiosAsync()?.join()? {
                if let Some(n) = KINDS.iter().position(|k| r.Kind().ok() == Some(*k)) {
                    if found[n] != State::On { found[n] = if r.State()? == RadioState::On { State::On } else { State::Off }; }
                }
            }
            Ok(found)
        };
        let s = read().unwrap_or([State::Missing; 2]);
        unsafe { let _ = PostMessageW(Some(HWND(hwnd as _)), WM_RADIOS, WPARAM(s[0] as usize | (s[1] as usize) << 8), LPARAM(0)); }
    });
}

/// Read the brightness of the panel's monitor over DDC/CI, setting it first if asked.
// ponytail: external monitors only; built-in laptop screens need WMI (WmiMonitorBrightness)
fn brightness(panel: HWND, set: Option<u32>) -> Option<u32> {
    unsafe {
        let mut m = [PHYSICAL_MONITOR::default()];
        GetPhysicalMonitorsFromHMONITOR(MonitorFromWindow(panel, MONITOR_DEFAULTTOPRIMARY), &mut m).ok()?;
        let h = m[0].hPhysicalMonitor;
        let (mut lo, mut now, mut hi) = (0, 0, 0);
        let ok = GetMonitorBrightness(h, &mut lo, &mut now, &mut hi) != 0 && hi > lo;
        if let (true, Some(p)) = (ok, set) { now = lo + (hi - lo) * p / 100; SetMonitorBrightness(h, now); }
        let _ = DestroyPhysicalMonitors(&m);
        ok.then(|| (now.clamp(lo, hi) - lo) * 100 / (hi - lo))
    }
}

impl Panel {
    pub fn new(g: &Gfx, hwnd: HWND) -> Result<Panel> {
        let (target, root) = g.attach(hwnd)?;
        let glass = g.glass(18.0, 170)?;
        let face = g.comp.CreateSpriteVisual()?;
        root.Children()?.InsertAtTop(&glass.root)?;
        root.Children()?.InsertAtTop(&face)?;
        let fade = g.comp.CreateScalarKeyFrameAnimation()?;
        fade.InsertKeyFrame(0.0, 0.0)?;
        fade.InsertKeyFrame(1.0, 1.0)?;
        fade.SetDuration(TimeSpan { Duration: 1_600_000 })?; // 160 ms
        // Monitors answer slowly, so one thread talks to them and skips to the newest request.
        let (monitor, jobs) = channel::<Option<u32>>();
        let to = hwnd.0 as isize;
        std::thread::spawn(move || while let Ok(mut job) = jobs.recv() {
            while let Ok(newer) = jobs.try_recv() { job = newer.or(job); }
            let now = brightness(HWND(to as _), job);
            if job.is_none() { unsafe { let _ = PostMessageW(Some(HWND(to as _)), WM_BRIGHT, WPARAM(now.map_or(0, |v| v as usize + 1)), LPARAM(0)); } }
        });
        let _ = monitor.send(None);
        Ok(Panel { hwnd, root, face, fade, glass, radios: Cell::new([State::Missing; 2]), volume: Cell::new(None), light: Cell::new(None), drag: Cell::new(None), monitor, _target: target })
    }

    /// Open under the right end of this monitor's bar, or close.
    pub fn toggle(&self, g: &Gfx, screen: RECT) -> Result<()> {
        unsafe {
            if IsWindowVisible(self.hwnd).as_bool() { self.close(); return Ok(()); }
            SetWindowPos(self.hwnd, None, screen.right - W as i32 - 8, screen.top + crate::bar::H as i32 + 8, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE)?;
            radios(self.hwnd, None);
            let _ = self.monitor.send(None);
            self.volume.set(sys::volume());
            self.draw(g)?;
            self.root.StartAnimation(h!("Opacity"), &self.fade)?;
            let _ = ShowWindow(self.hwnd, SW_SHOW);
            let _ = SetForegroundWindow(self.hwnd); // losing focus again is what closes it
            Ok(())
        }
    }
    fn close(&self) {
        self.drag.set(None);
        unsafe { let _ = ShowWindow(self.hwnd, SW_HIDE); }
    }

    /// Follow volume changes made elsewhere, such as the keyboard keys.
    pub fn tick(&self, g: &Gfx) -> Result<()> {
        if !unsafe { IsWindowVisible(self.hwnd) }.as_bool() || self.drag.get().is_some() { return Ok(()); }
        let v = sys::volume();
        if self.volume.replace(v) == v { return Ok(()); }
        self.draw(g)
    }

    fn slide(&self, g: &Gfx, x: f32) -> Result<()> {
        let v = percent(x);
        let level = if self.drag.get() == Some(Hit::Light) { &self.light } else { &self.volume };
        if level.get().is_none() || level.get() == Some(v) { return Ok(()); }
        level.set(Some(v));
        if self.drag.get() == Some(Hit::Light) { let _ = self.monitor.send(Some(v)); } else { sys::set_volume(v as f32 / 100.0); }
        self.draw(g)
    }

    fn act(&self, g: &Gfx, h: Hit) -> Result<()> {
        match h {
            Hit::Radio(n) => {
                let mut s = self.radios.get();
                if s[n] == State::Missing { return Ok(()); }
                let on = s[n] == State::Off;
                s[n] = if on { State::On } else { State::Off }; // show it now; the worker reports the truth
                self.radios.set(s);
                radios(self.hwnd, Some((n, on)));
                self.draw(g)?;
            }
            Hit::Tile(n) => {
                self.close();
                match TILES[n].2 { Do::Page(p) => sys::launch(p), Do::Keys(k) => sys::win_key(self.hwnd, k) }
            }
            Hit::Settings => { self.close(); sys::launch("ms-settings:"); }
            Hit::Light | Hit::Sound => {}
        }
        Ok(())
    }

    pub fn message(&self, g: &Gfx, msg: u32, w: WPARAM, l: LPARAM) -> Result<Option<LRESULT>> {
        let (x, y) = ((l.0 as i16) as f32, ((l.0 >> 16) as i16) as f32);
        let at = hit(x, y, self.light.get().is_some());
        match msg {
            WM_LBUTTONDOWN if matches!(at, Some(Hit::Light | Hit::Sound)) => { self.drag.set(at); unsafe { SetCapture(self.hwnd); } self.slide(g, x)?; }
            WM_MOUSEMOVE if self.drag.get().is_some() && w.0 & 1 != 0 => self.slide(g, x)?, // 1: left button held
            WM_LBUTTONUP if self.drag.take().is_some() => unsafe { let _ = ReleaseCapture(); },
            WM_LBUTTONUP => if let Some(h) = at { self.act(g, h)?; },
            WM_RBUTTONUP => if let Some(Hit::Radio(n)) = at {
                self.close();
                sys::launch(["ms-settings:network-wifi", "ms-settings:bluetooth"][n]);
            },
            WM_RADIOS => {
                let s = |v: usize| match v & 0xFF { 1 => State::Off, 2 => State::On, _ => State::Missing };
                self.radios.set([s(w.0), s(w.0 >> 8)]);
                self.draw(g)?;
            }
            WM_BRIGHT if self.drag.get().is_none() => { self.light.set(w.0.checked_sub(1).map(|v| v as u32)); self.draw(g)?; }
            WM_CLOSE => self.close(), // Alt+F4
            WM_ACTIVATE if w.0 & 0xFFFF == 0 => self.close(),
            WM_KEYDOWN if w.0 == VK_ESCAPE.0 as usize => self.close(),
            _ => return Ok(None),
        }
        Ok(Some(LRESULT(0)))
    }

    fn draw(&self, g: &Gfx) -> Result<()> {
        let light = self.light.get();
        let h = height(light.is_some());
        let brush = g.draw(W, h, |dc| unsafe {
            dc.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let ink = |r: f32, g: f32, b: f32, a: f32| dc.CreateSolidColorBrush(&D2D1_COLOR_F { r, g, b, a }, None);
            let (white, soft, card, blue, grey) = (ink(1., 1., 1., 0.96)?, ink(1., 1., 1., 0.78)?, ink(1., 1., 1., 0.10)?, ink(0.04, 0.52, 1., 1.)?, ink(1., 1., 1., 0.18)?);
            let round = |x: f32, y: f32, w: f32, h: f32, r: f32| D2D1_ROUNDED_RECT { rect: D2D_RECT_F { left: x, top: y, right: x + w, bottom: y + h }, radiusX: r, radiusY: r };
            // `side`: 0 starts at x, 0.5 is centred on it, 1 ends there
            let text = |s: &str, size: f32, bold: bool, x: f32, y: f32, side: f32, b: &ID2D1SolidColorBrush| -> Result<()> {
                let (t, w) = g.text(s, w!("Segoe UI Variable Text"), size, bold, 240.0)?;
                dc.DrawTextLayout(Vector2 { X: (x - w * side).round(), Y: y }, &t, b, D2D1_DRAW_TEXT_OPTIONS_NONE);
                Ok(())
            };
            let half = (W - 32.0) / 2.0;
            for (n, (name, svg)) in [("Wi-Fi", icon!("wifi")), ("Bluetooth", icon!("bluetooth"))].into_iter().enumerate() {
                let (x, s) = (12.0 + n as f32 * (half + 8.0), self.radios.get()[n]);
                dc.FillRoundedRectangle(&round(x, 12.0, half, 64.0, 14.0), &card);
                dc.FillEllipse(&D2D1_ELLIPSE { point: Vector2 { X: x + 28.0, Y: 44.0 }, radiusX: 17.0, radiusY: 17.0 }, if s == State::On { &blue } else { &grey });
                Gfx::svg(dc, svg, x + 19.0, 35.0, 18.0)?;
                text(name, 13.0, true, x + 54.0, 26.0, 0.0, if s == State::Missing { &soft } else { &white })?;
                text(match s { State::Missing => "Unavailable", State::Off => "Off", State::On => "On" }, 12.0, false, x + 54.0, 44.0, 0.0, &soft)?;
            }
            for (n, (name, svg, _)) in TILES.iter().enumerate() {
                let (x, y, w, h) = tile_at(n);
                dc.FillRoundedRectangle(&round(x, y, w, h, 12.0), &card);
                Gfx::svg(dc, svg, (x + w / 2.0 - 10.0).round(), y + 10.0, 20.0)?;
                text(name, 10.5, false, x + w / 2.0, y + 37.0, 0.5, &white)?;
            }
            let slider = |name: &str, y: f32, v: Option<u32>| -> Result<()> {
                dc.FillRoundedRectangle(&round(12.0, y, W - 24.0, 64.0, 14.0), &card);
                text(name, 13.0, true, TX, y + 7.0, 0.0, &white)?;
                text(&v.map_or("No device".into(), |v| format!("{v}%")), 12.0, false, TX + TW, y + 8.0, 1.0, &soft)?;
                dc.FillRoundedRectangle(&round(TX, y + 30.0, TW, KNOB, 12.0), &grey);
                // never narrower than the round end, so 0% still has something to grab
                dc.FillRoundedRectangle(&round(TX, y + 30.0, KNOB + (TW - KNOB) * v.unwrap_or(0) as f32 / 100.0, KNOB, 12.0), &white);
                Ok(())
            };
            if light.is_some() { slider("Display", 224.0, light)?; }
            let sy = sound_y(light.is_some());
            slider("Sound", sy, self.volume.get())?;
            if let Some((b, charging)) = sys::battery() { text(&format!("Battery {b}%{}", if charging { ", charging" } else { "" }), 12.0, false, 20.0, sy + 77.0, 0.0, &soft)?; }
            text("All Settings", 12.0, false, W - 46.0, sy + 77.0, 1.0, &white)?;
            Gfx::svg(dc, icon!("gear"), W - 38.0, sy + 76.0, 18.0)
        })?;
        unsafe { let _ = SetWindowPos(self.hwnd, None, 0, 0, W as i32, h as i32, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE); }
        self.glass.resize(W, h)?;
        self.face.SetSize(Vector2 { X: W, Y: h })?;
        self.face.SetBrush(&brush)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn slider_covers_the_whole_range() {
        assert_eq!([0.0, 38.0, W / 2.0, W - 38.0, W].map(percent), [0, 0, 50, 100, 100]);
    }
    #[test]
    fn every_part_can_be_hit() {
        for n in 0..TILES.len() {
            let (x, y, w, h) = tile_at(n);
            assert!(x + w <= W - 11.0);
            assert_eq!(hit(x + w / 2.0, y + h / 2.0, true), Some(Hit::Tile(n)));
        }
        assert_eq!([hit(50., 40., false), hit(300., 40., false)], [Some(Hit::Radio(0)), Some(Hit::Radio(1))]);
        assert_eq!([hit(100., 260., true), hit(100., 260., false), hit(100., 330., true)], [Some(Hit::Light), Some(Hit::Sound), Some(Hit::Sound)]);
        assert_eq!(hit(W - 30.0, height(true) - 20.0, true), Some(Hit::Settings));
    }
}
