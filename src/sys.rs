//! Everything we ask Windows: open windows, taskbar, appbars, volume, CPU, power.
use std::{cell::Cell, os::windows::process::CommandExt, process::Command};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::{Dwm::*, Gdi::*},
        Storage::Packaging::Appx::GetApplicationUserModelId,
        Media::Audio::{Endpoints::IAudioEndpointVolume, *},
        System::{Com::{StructuredStorage::PROPVARIANT, *}, Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS, SetSuspendState}, Shutdown::LockWorkStation,
            LibraryLoader::*, SystemInformation::GetLocalTime, Threading::*},
        UI::{Input::KeyboardAndMouse::*, Shell::{PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow}, *}, WindowsAndMessaging::*},
    },
    core::*,
};

pub const WM_APPBAR: u32 = WM_APP + 1;

/// `here` is false for a window on another virtual desktop.
pub struct Win { pub hwnd: HWND, pub key: String, pub target: String, pub here: bool }

pub fn text_of(hwnd: HWND) -> String {
    let mut b = [0u16; 512];
    let n = unsafe { GetWindowTextW(hwnd, &mut b) };
    String::from_utf16_lossy(&b[..n as usize])
}
pub fn class_of(hwnd: HWND) -> String {
    let mut b = [0u16; 128];
    let n = unsafe { GetClassNameW(hwnd, &mut b) };
    String::from_utf16_lossy(&b[..n as usize])
}
pub fn exe_of(hwnd: HWND) -> Option<String> {
    unsafe {
        let mut pid = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        let p = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let (mut b, mut n) = ([0u16; 1024], 1024u32);
        let r = QueryFullProcessImageNameW(p, PROCESS_NAME_WIN32, PWSTR(b.as_mut_ptr()), &mut n);
        let _ = CloseHandle(p);
        r.ok()?;
        Some(String::from_utf16_lossy(&b[..n as usize]))
    }
}
/// Store apps share one host exe, so they are told apart by app id.
fn app_id(hwnd: HWND) -> Option<String> {
    unsafe {
        let store: IPropertyStore = SHGetPropertyStoreForWindow(hwnd).ok()?;
        let key = PROPERTYKEY { fmtid: GUID::from_u128(0x9F4C2855_9F79_4B39_A8D0_E1D42DE1D5F3), pid: 5 };
        let v: PROPVARIANT = store.GetValue(&key).ok()?;
        BSTR::try_from(&v).ok().map(|s| s.to_string()).filter(|s| !s.is_empty())
    }
}
/// Key used to match windows to dock icons: lowercase exe name, or the app id for Store apps.
pub fn key_of(path: &str) -> String {
    path.strip_prefix("shell:AppsFolder\\").unwrap_or_else(|| path.rsplit('\\').next().unwrap_or(path)).to_lowercase()
}

/// Is this a taskbar-style window, and if so, is it on the current virtual desktop?
fn app_window(h: HWND, other_desktops: bool) -> Option<bool> {
    unsafe {
        if !IsWindowVisible(h).as_bool() || GetWindowTextLengthW(h) == 0 { return None; }
        let ex = WINDOW_EX_STYLE(GetWindowLongPtrW(h, GWL_EXSTYLE) as u32);
        if ex.contains(WS_EX_TOOLWINDOW) { return None; }
        if !ex.contains(WS_EX_APPWINDOW) && (ex.contains(WS_EX_NOACTIVATE) || GetWindow(h, GW_OWNER).is_ok_and(|o| !o.is_invalid())) { return None; }
        let mut cloaked = 0u32;
        let _ = DwmGetWindowAttribute(h, DWMWA_CLOAKED, &mut cloaked as *mut _ as _, 4);
        match cloaked {
            0 => (class_of(h) != "Progman").then_some(true),
            DWM_CLOAKED_SHELL if other_desktops && on_other_desktop(h) => Some(false),
            _ => None, // suspended Store apps
        }
    }
}
fn is_app_window(h: HWND) -> bool { app_window(h, false) == Some(true) }

fn on_other_desktop(h: HWND) -> bool {
    thread_local!(static DESKTOPS: Option<IVirtualDesktopManager> = unsafe { CoCreateInstance(&VirtualDesktopManager, None, CLSCTX_ALL).ok() });
    DESKTOPS.with(|d| d.as_ref().is_some_and(|d| unsafe {
        d.IsWindowOnCurrentVirtualDesktop(h).is_ok_and(|on| !on.as_bool()) && d.GetWindowDesktopId(h).is_ok_and(|id| id != GUID::zeroed())
    }))
}

/// Taskbar-style windows on every virtual desktop, front-most first.
pub fn windows() -> Vec<Win> {
    unsafe extern "system" fn each(h: HWND, l: LPARAM) -> BOOL {
        unsafe { (*(l.0 as *mut Vec<HWND>)).push(h) }
        TRUE
    }
    let mut hs: Vec<HWND> = vec![];
    unsafe { let _ = EnumWindows(Some(each), LPARAM(&mut hs as *mut _ as isize)); }
    hs.into_iter().filter_map(|hwnd| {
        let here = app_window(hwnd, true)?;
        let exe = exe_of(hwnd)?;
        let target = if exe.to_lowercase().ends_with("applicationframehost.exe") { format!("shell:AppsFolder\\{}", app_id(hwnd)?) } else { exe };
        Some(Win { hwnd, key: key_of(&target), target, here })
    }).collect()
}

/// Every monitor's rectangle, primary first.
pub fn monitors() -> Vec<RECT> {
    unsafe extern "system" fn each(_: HMONITOR, _: HDC, r: *mut RECT, l: LPARAM) -> BOOL {
        unsafe { (*(l.0 as *mut Vec<RECT>)).push(*r) }
        TRUE
    }
    let mut v: Vec<RECT> = vec![];
    unsafe { let _ = EnumDisplayMonitors(None, None, Some(each), LPARAM(&mut v as *mut _ as isize)); }
    v.sort_by_key(|r| ((r.left, r.top) != (0, 0), r.left)); // the primary monitor is always at 0,0
    v
}

/// Friendly name, such as "Google Chrome" for chrome.exe.
pub fn app_name(target: &str) -> String {
    unsafe {
        let take = |p: PWSTR| { let s = p.to_string().unwrap_or_default(); CoTaskMemFree(Some(p.0 as _)); s };
        let item: Result<IShellItem2> = SHCreateItemFromParsingName(&HSTRING::from(target), None);
        let desc = PROPERTYKEY { fmtid: GUID::from_u128(0x0CEF7D53_FA64_11D1_A203_0000F81FEDEE), pid: 3 };
        item.ok().and_then(|i| i.GetString(&desc).map(take).ok().filter(|s| !s.trim().is_empty())
                .or_else(|| i.GetDisplayName(SIGDN_NORMALDISPLAY).map(take).ok()))
            .unwrap_or_else(|| key_of(target))
    }
}

pub fn launch(target: &str) {
    let t = HSTRING::from(target);
    std::thread::spawn(move || unsafe { // a slow app start must not freeze the animation
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        ShellExecuteW(None, w!("open"), &t, None, None, SW_SHOWNORMAL);
    });
}

pub fn focus(h: HWND) {
    unsafe {
        if IsIconic(h).as_bool() && !crate::fx::restore(h) { let _ = ShowWindowAsync(h, SW_RESTORE); }
        let _ = SetForegroundWindow(h);
    }
}

/// For one monitor: is a full-screen window in front (video, game, F11), and is any window maximized?
pub fn coverage(screen: RECT) -> (bool, bool) {
    struct Scan { on: HMONITOR, screen: RECT, full: Option<bool>, max: bool }
    unsafe extern "system" fn each(h: HWND, l: LPARAM) -> BOOL {
        unsafe {
            let s = &mut *(l.0 as *mut Scan);
            if IsIconic(h).as_bool() || MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST) != s.on || !is_app_window(h) { return TRUE; }
            s.max |= IsZoomed(h).as_bool();
            let mut r = RECT::default();
            let _ = GetWindowRect(h, &mut r);
            let fills = r.left <= s.screen.left && r.top <= s.screen.top && r.right >= s.screen.right && r.bottom >= s.screen.bottom
                && GetWindowLongPtrW(h, GWL_STYLE) as u32 & WS_CAPTION.0 != WS_CAPTION.0;
            let floating = GetWindowLongPtrW(h, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0 != 0; // e.g. picture-in-picture over a video
            if s.full.is_none() && (fills || !floating) { s.full = Some(fills); }
            TRUE
        }
    }
    let middle = POINT { x: (screen.left + screen.right) / 2, y: (screen.top + screen.bottom) / 2 };
    let mut s = Scan { on: unsafe { MonitorFromPoint(middle, MONITOR_DEFAULTTONEAREST) }, screen, full: None, max: false };
    unsafe { let _ = EnumWindows(Some(each), LPARAM(&mut s as *mut _ as isize)); }
    (s.full == Some(true), s.max)
}

/// Bring all of an app's windows forward, the first one on top and focused.
pub fn raise_all(wins: &[HWND]) {
    let Some(&first) = wins.first() else { return };
    focus(first);
    let mut above = first; // Windows refuses "to the top" from a background app, but "just below that one" is fine
    for &h in &wins[1..] {
        unsafe {
            if IsIconic(h).as_bool() { continue; }
            let _ = SetWindowPos(h, Some(above), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS); // async: a hung app must not freeze us
        }
        above = h;
    }
}

/// Dark popup menus. Undocumented but long-lived uxtheme call (#135); without it menus are just light.
pub fn dark_menus() {
    unsafe {
        let Ok(dll) = LoadLibraryExW(w!("uxtheme.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32) else { return };
        if let Some(f) = GetProcAddress(dll, PCSTR(135 as _)) {
            let set_mode: unsafe extern "system" fn(i32) -> i32 = std::mem::transmute(f);
            set_mode(2); // always dark
        }
    }
}

/// What to save in pins.txt: Store apps by id, because their folder name changes with every update.
pub fn pin_target(target: &str, hwnd: Option<HWND>) -> String {
    let id = || unsafe {
        let mut pid = 0;
        GetWindowThreadProcessId(hwnd?, Some(&mut pid));
        let p = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let (mut b, mut n) = ([0u16; 256], 256u32);
        let r = GetApplicationUserModelId(p, &mut n, Some(PWSTR(b.as_mut_ptr())));
        let _ = CloseHandle(p);
        (r.is_ok() && n > 1).then(|| format!("shell:AppsFolder\\{}", String::from_utf16_lossy(&b[..n as usize - 1])))
    };
    if target.contains("\\WindowsApps\\") { id().unwrap_or_else(|| target.into()) } else { target.into() }
}

pub fn is_desktop(h: HWND) -> bool { matches!(class_of(h).as_str(), "Progman" | "WorkerW") }

/// Mouse position. Debug builds can pretend, with DC_CURSOR=x,y, so hovering can be tested hands-off.
pub fn cursor() -> POINT {
    #[cfg(debug_assertions)]
    if let Some((x, y)) = std::env::var("DC_CURSOR").ok().and_then(|v| v.split_once(',').map(|(x, y)| (x.to_string(), y.to_string()))) {
        return POINT { x: x.parse().unwrap_or(0), y: y.parse().unwrap_or(0) };
    }
    let mut p = POINT::default();
    unsafe { let _ = GetCursorPos(&mut p); }
    p
}

/// Maximized, or covering its whole monitor: what the dock and bar react to.
pub fn is_big(h: HWND) -> bool {
    unsafe {
        let mut m = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let mut r = RECT::default();
        let _ = GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mut m);
        let _ = GetWindowRect(h, &mut r);
        let s = m.rcMonitor;
        IsZoomed(h).as_bool() || (r.left <= s.left && r.top <= s.top && r.right >= s.right && r.bottom >= s.bottom)
    }
}

/// Explorer's own taskbar, not the stand-in that collects tray icons.
pub fn real_taskbar() -> Option<HWND> {
    unsafe {
        let mut h = HWND::default();
        loop {
            h = FindWindowExW(None, Some(h), w!("Shell_TrayWnd"), None).ok()?;
            if exe_of(h).is_some_and(|e| key_of(&e) == "explorer.exe") { return Some(h); }
        }
    }
}

/// Show or hide the real Windows taskbar on every monitor. No patching: they are ordinary windows.
pub fn taskbar(show: bool) {
    unsafe {
        let mut bars: Vec<HWND> = real_taskbar().into_iter().collect();
        let mut h = HWND::default();
        while let Ok(next) = FindWindowExW(None, Some(h), w!("Shell_SecondaryTrayWnd"), None) { h = next; bars.push(h); }
        for h in bars {
            if IsWindowVisible(h).as_bool() != show { let _ = ShowWindowAsync(h, if show { SW_SHOWNA } else { SW_HIDE }); }
        }
    }
}

/// Reserve the top of a monitor so maximized windows stop below the bar.
pub fn reserve_top(hwnd: HWND, screen: RECT, px: i32) {
    unsafe {
        let mut d = APPBARDATA { cbSize: size_of::<APPBARDATA>() as u32, hWnd: hwnd, uCallbackMessage: WM_APPBAR, uEdge: ABE_TOP,
            rc: RECT { bottom: screen.top + px, ..screen }, ..Default::default() };
        SHAppBarMessage(ABM_NEW, &mut d);
        SHAppBarMessage(ABM_SETPOS, &mut d);
    }
}
pub fn unreserve(hwnd: HWND) {
    unsafe { SHAppBarMessage(ABM_REMOVE, &mut APPBARDATA { cbSize: size_of::<APPBARDATA>() as u32, hWnd: hwnd, ..Default::default() }); }
}

fn endpoint() -> Result<IAudioEndpointVolume> {
    unsafe {
        let e: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        e.GetDefaultAudioEndpoint(eRender, eMultimedia)?.Activate(CLSCTX_ALL, None)
    }
}
/// Volume percent, 0 when muted; None without a sound device.
pub fn volume() -> Option<u32> {
    unsafe {
        let v = endpoint().ok()?;
        if v.GetMute().ok()?.as_bool() { return Some(0); }
        Some((v.GetMasterVolumeLevelScalar().ok()? * 100.0).round() as u32)
    }
}
pub fn set_volume(to: f32) {
    unsafe {
        if let Ok(v) = endpoint() {
            let _ = v.SetMasterVolumeLevelScalar(to.clamp(0.0, 1.0), std::ptr::null());
            let _ = v.SetMute(false, std::ptr::null());
        }
    }
}

#[derive(Default)]
pub struct Cpu(Cell<(u64, u64)>);
impl Cpu {
    /// Percent busy since the previous call.
    pub fn sample(&self) -> u32 {
        let (mut i, mut k, mut u) = Default::default();
        unsafe { let _ = GetSystemTimes(Some(&mut i), Some(&mut k), Some(&mut u)); }
        let n = |f: FILETIME| (f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64;
        let (idle, total) = (n(i), n(k) + n(u)); // kernel time already includes idle
        let (pi, pt) = self.0.replace((idle, total));
        if pt == 0 || total <= pt { 0 } else { 100 - ((idle - pi) * 100 / (total - pt)).min(100) as u32 }
    }
}

pub fn clock() -> String {
    let t = unsafe { GetLocalTime() };
    let day = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"][t.wDayOfWeek as usize % 7];
    let mon = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"][(t.wMonth as usize + 11) % 12];
    format!("{day} {} {mon}  {:02}:{:02}", t.wDay, t.wHour, t.wMinute)
}

/// False for an administrator's window: Windows drops keys and messages we send there.
pub fn reachable(h: HWND) -> bool {
    unsafe {
        let mut pid = 0;
        GetWindowThreadProcessId(h, Some(&mut pid));
        OpenProcess(PROCESS_VM_READ, false, pid).map(|p| { let _ = CloseHandle(p); }).is_ok()
    }
}

/// Press Win together with other keys: none opens Start, N notifications, K cast, P project.
pub fn win_key(from: HWND, keys: &[u16]) {
    let ev = |vk: u16, up: bool| INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT {
        wVk: VIRTUAL_KEY(vk), dwFlags: if up { KEYEVENTF_KEYUP } else { Default::default() }, ..Default::default() } } };
    let all = || std::iter::once(&VK_LWIN.0).chain(keys);
    let mut v: Vec<INPUT> = all().map(|k| ev(*k, false)).collect();
    v.extend(all().collect::<Vec<_>>().into_iter().rev().map(|k| ev(*k, true)));
    unsafe {
        // Windows drops our key presses while an admin window has focus, so take focus first in that case only.
        if !reachable(GetForegroundWindow()) { let _ = SetForegroundWindow(from); }
        SendInput(&v, size_of::<INPUT>() as i32);
    }
}

/// Battery percent and whether it is charging; None on a desktop PC.
pub fn battery() -> Option<(u8, bool)> {
    let mut s = SYSTEM_POWER_STATUS::default();
    unsafe { GetSystemPowerStatus(&mut s).ok()?; }
    (s.BatteryFlag & 128 == 0 && s.BatteryLifePercent <= 100).then_some((s.BatteryLifePercent, s.ACLineStatus == 1))
}

/// Popup menu centred above `at`, or at the cursor; returns the chosen id, 0 if dismissed. Empty text draws a separator.
pub fn menu(owner: HWND, at: Option<POINT>, items: &[(usize, &str)]) -> usize {
    unsafe {
        let Ok(m) = CreatePopupMenu() else { return 0 };
        for (id, s) in items {
            let _ = if s.is_empty() { AppendMenuW(m, MF_SEPARATOR, 0, None) } else { AppendMenuW(m, MF_STRING, *id, &HSTRING::from(*s)) };
        }
        let mut p = POINT::default();
        let _ = GetCursorPos(&mut p);
        let align = if at.is_some() { TPM_CENTERALIGN | TPM_BOTTOMALIGN } else { Default::default() };
        let p = at.unwrap_or(p);
        let before = GetForegroundWindow();
        let _ = SetForegroundWindow(owner); // otherwise the menu won't close on an outside click
        let r = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON | align, p.x, p.y, None, owner, None);
        let _ = DestroyMenu(m);
        if GetForegroundWindow() == owner { let _ = SetForegroundWindow(before); } // or typing would go nowhere
        r.0 as usize
    }
}

pub fn power(owner: HWND) {
    let ask = |s: PCWSTR| unsafe { MessageBoxW(Some(owner), s, w!("Power"), MB_OKCANCEL | MB_ICONWARNING | MB_TOPMOST) == IDOK };
    let run = |a: &str| { let _ = Command::new("shutdown").args([a, "/t", "0"]).creation_flags(CREATE_NO_WINDOW.0).spawn(); };
    match menu(owner, None, &[(1, "Lock"), (2, "Sleep"), (0, ""), (3, "Restart\u{2026}"), (4, "Shut Down\u{2026}")]) {
        1 => unsafe { let _ = LockWorkStation(); },
        2 => unsafe { let _ = SetSuspendState(false, false, false); },
        3 if ask(w!("Restart this PC now? Unsaved work will be lost.")) => run("/r"),
        4 if ask(w!("Shut down this PC now? Unsaved work will be lost.")) => run("/s"),
        _ => {}
    }
}

pub fn region(hwnd: HWND, r: RECT) {
    // Windows owns the region afterwards, so it is not deleted here.
    unsafe { let _ = SetWindowRgn(hwnd, Some(CreateRectRgn(r.left, r.top, r.right, r.bottom)), false); }
}
