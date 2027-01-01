//! Notification-area icons. Apps send these to the top-most window of class Shell_TrayWnd, so we
//! own one, keep a copy of what arrives, and pass everything on to the real taskbar.
use crate::sys;
use std::{cell::{Cell, RefCell}, collections::BTreeSet, path::PathBuf};
use windows::{
    Win32::{Foundation::*, Graphics::Imaging::*, System::{Com::*, DataExchange::COPYDATASTRUCT}, UI::WindowsAndMessaging::*},
    core::*,
};

pub const WM_TRAY: u32 = WM_APP + 2; // posted to the bar when icons change

#[derive(Clone, PartialEq)]
pub struct Pixels { pub w: u32, pub h: u32, pub bits: Vec<u8> }

struct Icon { owner: isize, id: u32, guid: u128, callback: u32, version: u32, hidden_by_app: bool, tip: String, key: String, image: Option<Pixels> }

/// The fields we use from a Shell_NotifyIcon message (always the 32-bit handle layout).
#[derive(Debug, PartialEq)]
struct Notice { action: u32, owner: isize, id: u32, flags: u32, callback: u32, icon: isize, tip: String, state: u32, mask: u32, version: u32, guid: u128 }

fn parse(b: &[u8]) -> Option<Notice> {
    let n = |o: usize| b.get(o..o + 4).map(|s| u32::from_le_bytes(s.try_into().unwrap()));
    if n(0)? != 0x34753423 { return None; }
    let handle = |o| n(o).map(|v| v as i32 as isize); // handles are sign-extended 32-bit values
    let tip: Vec<u16> = b.get(32..288).unwrap_or(&[]).chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|c| *c != 0).collect();
    let flags = n(20)?;
    Some(Notice { action: n(4)?, owner: handle(12)?, id: n(16)?, flags, callback: n(24)?, icon: handle(28)?, tip: String::from_utf16_lossy(&tip),
        state: n(288).unwrap_or(0), mask: n(292).unwrap_or(0), version: n(808).unwrap_or(0),
        guid: if flags & 0x20 != 0 { b.get(944..960).map_or(0, |g| u128::from_le_bytes(g.try_into().unwrap())) } else { 0 } })
}

fn pixels(icon: isize) -> Option<Pixels> {
    unsafe {
        let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        let src = WICConvertBitmapSource(&GUID_WICPixelFormat32bppPBGRA, &wic.CreateBitmapFromHICON(HICON(icon as _)).ok()?).ok()?;
        let (mut w, mut h) = (0, 0);
        src.GetSize(&mut w, &mut h).ok()?;
        let mut bits = vec![0; (w * h * 4) as usize];
        src.CopyPixels(std::ptr::null(), w * 4, &mut bits).ok()?;
        Some(Pixels { w, h, bits })
    }
}

pub struct Tray { hwnd: HWND, bar: HWND, real: HWND, icons: RefCell<Vec<Icon>>, off: RefCell<BTreeSet<String>>, file: PathBuf, pub open: Cell<bool>, pub revision: Cell<u32> }

impl Tray {
    pub fn new(hwnd: HWND, bar: HWND, file: PathBuf) -> Tray {
        let off = std::fs::read_to_string(&file).unwrap_or_default().lines().map(|l| l.trim().to_lowercase()).filter(|l| !l.is_empty()).collect();
        Tray { hwnd, bar, real: sys::real_taskbar().unwrap_or_default(), icons: Default::default(), off: RefCell::new(off), file, open: Cell::new(false), revision: Cell::new(0) }
    }

    /// Take over, then ask running apps to send their icons again.
    pub fn start(&self) {
        self.raise();
        unsafe { let _ = PostMessageW(Some(HWND_BROADCAST), RegisterWindowMessageW(w!("TaskbarCreated")), WPARAM(0), LPARAM(0)); }
    }
    /// Apps find whichever taskbar window is top-most, so stay above the real one.
    pub fn raise(&self) {
        unsafe { let _ = SetWindowPos(self.hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE); }
    }
    pub fn explorer_restarted(&self) -> bool { sys::real_taskbar() != Some(self.real) }

    fn changed(&self) {
        self.revision.set(self.revision.get().wrapping_add(1));
        unsafe { let _ = PostMessageW(Some(self.bar), WM_TRAY, WPARAM(0), LPARAM(0)); }
    }

    pub fn message(&self, msg: u32, w: WPARAM, l: LPARAM) -> Option<LRESULT> {
        unsafe {
            match msg {
                WM_COPYDATA => {
                    let data = (l.0 as *const COPYDATASTRUCT).as_ref()?;
                    let answer = if data.dwData != 1 || data.lpData.is_null() { None } else {
                        parse(std::slice::from_raw_parts(data.lpData as *const u8, data.cbData as usize)).and_then(|n| self.notice(n))
                    };
                    let mut r = 0usize;
                    SendMessageTimeoutW(self.real, msg, w, l, SMTO_ABORTIFHUNG, 250, Some(&mut r));
                    // The real taskbar refuses an icon it already has; the app should still hear "yes".
                    Some(LRESULT(answer.map_or(r as isize, |yes| yes as isize)))
                }
                WM_COMMAND | WM_USER..0xC000 => { let _ = PostMessageW(Some(self.real), msg, w, l); Some(LRESULT(0)) }
                _ => None,
            }
        }
    }

    /// Our answer to the app, or None to give it the real taskbar's.
    fn notice(&self, n: Notice) -> Option<bool> {
        // Volume, network and battery: the bar and quick settings already cover these.
        const SYSTEM: [u32; 3] = [0x7820AE73, 0x7820AE74, 0x7820AE75];
        if n.guid != 0 && SYSTEM.contains(&(n.guid as u32)) { return None; }
        let same = |i: &Icon| if n.guid != 0 { i.guid == n.guid } else { i.owner == n.owner && i.id == n.id };
        let image = (n.flags & 2 != 0 && n.icon != 0).then(|| pixels(n.icon)).flatten();
        let mut icons = self.icons.borrow_mut();
        let at = icons.iter().position(same);
        match n.action {
            0 | 1 => {
                let fresh = at.is_none();
                // An update to an icon we never saw: say no, so the app adds it again in full.
                if fresh && n.action == 1 && n.flags & 1 == 0 { return Some(false); }
                let at = at.unwrap_or_else(|| {
                    let exe = sys::exe_of(HWND(n.owner as _)).unwrap_or_default();
                    icons.push(Icon { owner: n.owner, id: n.id, guid: n.guid, callback: 0, version: 0, hidden_by_app: false, tip: String::new(), key: sys::key_of(&exe), image: None });
                    icons.len() - 1
                });
                let i = &mut icons[at];
                let before = (i.hidden_by_app, i.image.clone());
                (i.owner, i.id) = (n.owner, n.id);
                if n.flags & 1 != 0 { i.callback = n.callback; }
                if n.flags & 4 != 0 { i.tip = n.tip; }
                if n.flags & 8 != 0 && n.mask & 1 != 0 { i.hidden_by_app = n.state & 1 != 0; }
                if image.is_some() { i.image = image; }
                let differs = fresh || before != (i.hidden_by_app, i.image.clone());
                drop(icons);
                if differs { self.changed(); }
                Some(true)
            }
            2 => { if let Some(a) = at { icons.remove(a); drop(icons); self.changed(); } None }
            4 => { if let Some(a) = at { icons[a].version = n.version; } at.map(|_| true) }
            _ => None,
        }
    }

    pub fn tip(&self, owner: isize, id: u32) -> Option<String> {
        self.icons.borrow().iter().find(|i| i.owner == owner && i.id == id).map(|i| if i.tip.trim().is_empty() { i.key.trim_end_matches(".exe").into() } else { i.tip.trim().into() })
    }

    /// Forget icons whose app has gone without saying goodbye.
    pub fn prune(&self) {
        let mut icons = self.icons.borrow_mut();
        let n = icons.len();
        icons.retain(|i| unsafe { IsWindow(Some(HWND(i.owner as _))).as_bool() });
        if icons.len() != n { drop(icons); self.changed(); }
    }

    /// Icons to draw, left to right, as (owner, id, picture); and whether any are tucked away.
    pub fn visible(&self) -> (Vec<(isize, u32, Pixels)>, bool) {
        let (icons, off) = (self.icons.borrow(), self.off.borrow());
        let live = || icons.iter().filter(|i| !i.hidden_by_app && i.image.is_some());
        (live().filter(|i| self.open.get() || !off.contains(&i.key)).map(|i| (i.owner, i.id, i.image.clone().unwrap())).collect(),
            live().any(|i| off.contains(&i.key)))
    }

    /// Hand a mouse event to the app that owns the icon.
    pub fn mouse(&self, owner: isize, id: u32, msg: u32) {
        let Some((callback, version)) = self.icons.borrow().iter().find(|i| i.owner == owner && i.id == id).map(|i| (i.callback, i.version)) else { return };
        unsafe {
            let hwnd = HWND(owner as _);
            let mut pid = 0;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            let _ = AllowSetForegroundWindow(pid); // so its menu can take focus and close properly
            let mut p = POINT::default();
            let _ = GetCursorPos(&mut p);
            let send = |event: u32| {
                let (w, l) = if version >= 4 { ((p.x as u16 as usize) | (p.y as u16 as usize) << 16, event as isize | (id as isize) << 16) } else { (id as usize, event as isize) };
                let _ = PostMessageW(Some(hwnd), callback, WPARAM(w), LPARAM(l));
            };
            send(msg);
            if version >= 3 && msg == WM_LBUTTONUP { send(WM_USER); } // NIN_SELECT
            if version >= 3 && msg == WM_RBUTTONUP { send(WM_CONTEXTMENU); }
        }
    }

    /// Menu of every tray app; a tick means it is shown in the bar.
    pub fn manage(&self) {
        let mut apps: Vec<(String, String)> = vec![];
        for i in self.icons.borrow().iter().filter(|i| !i.hidden_by_app && i.image.is_some()) {
            if !apps.iter().any(|a| a.0 == i.key) {
                let tip = i.tip.lines().next().unwrap_or("").trim().replace('&', "&&");
                apps.push((i.key.clone(), if tip.is_empty() { i.key.trim_end_matches(".exe").to_string() } else { tip }));
            }
        }
        let rows: Vec<String> = { let off = self.off.borrow(); apps.iter().map(|(k, t)| format!("{}{t}", if off.contains(k) { "      " } else { "\u{2713}  " })).collect() };
        let mut items: Vec<(usize, &str)> = rows.iter().enumerate().map(|(n, r)| (n + 1, r.as_str())).collect();
        if items.is_empty() { items.push((0, "No tray icons")); }
        let Some((key, _)) = sys::menu(self.bar, None, &items).checked_sub(1).and_then(|n| apps.get(n)) else { return };
        let text = {
            let mut off = self.off.borrow_mut();
            if !off.remove(key) { off.insert(key.clone()); }
            off.iter().map(|k| format!("{k}\n")).collect::<String>()
        };
        if let Err(e) = std::fs::write(&self.file, text) { eprintln!("tray choices not saved: {e}"); }
        self.changed();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reads_a_notify_message() {
        let mut b = vec![0u8; 964];
        let mut put = |o: usize, v: u32| b[o..o + 4].copy_from_slice(&v.to_le_bytes());
        for (o, v) in [(0, 0x34753423), (4, 1), (12, 0xFFFF0010), (16, 7), (20, 0x7), (24, 0x401), (28, 99), (808, 4)] { put(o, v); }
        b[32] = b'H'; b[34] = b'i';
        let n = parse(&b).unwrap();
        assert_eq!((n.action, n.id, n.callback, n.icon, n.version, n.guid), (1, 7, 0x401, 99, 4, 0));
        assert_eq!((n.owner, n.tip.as_str()), (0xFFFF0010u32 as i32 as isize, "Hi"));
    }
    #[test]
    fn rejects_junk_and_short_messages() {
        assert!(parse(&[]).is_none() && parse(&[0; 964]).is_none());
        assert!(parse(&0x34753423u32.to_le_bytes()).is_none());
    }
}
