//! The front app's menus, shown in the top bar like on a Mac.
//! An app with an ordinary Windows menu has it moved here; the rest get menus that press the app's own shortcuts.
use crate::sys;
use std::{cell::RefCell, path::PathBuf, time::{Duration, Instant}};
use windows::{Win32::{Foundation::*, UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*}}, core::*};

/// On an app's window while its menu is up here. It outlives a crash of ours, so the menu is never lost.
const PROP: PCWSTR = w!("desktop_custom_menu");

/// Label and what it does: a shortcut, `go:` something to open, or `close`. An empty label is a separator.
type Item = (&'static str, &'static str);
type Menu = (&'static str, &'static [Item]);

const LINE: Item = ("", "");
const EDIT: Menu = ("Edit", &[("Undo", "Ctrl+Z"), ("Redo", "Ctrl+Y"), LINE, ("Cut", "Ctrl+X"), ("Copy", "Ctrl+C"), ("Paste", "Ctrl+V"), LINE, ("Select All", "Ctrl+A"), ("Find", "Ctrl+F")]);
const GO: Menu = ("Go", &[("Home", "go:shell:Profile"), ("Desktop", "go:shell:Desktop"), ("Documents", "go:shell:Personal"), ("Downloads", "go:shell:Downloads"), ("Pictures", "go:shell:My Pictures"), LINE,
    ("This PC", "go:shell:MyComputerFolder"), ("Recycle Bin", "go:shell:RecycleBinFolder")]);

const DESKTOP: &[Menu] = &[("File", &[("New Explorer Window", "go:explorer.exe"), LINE, ("Settings", "go:ms-settings:")]), GO];
const EXPLORER: &[Menu] = &[
    ("File", &[("New Window", "Ctrl+N"), ("New Tab", "Ctrl+T"), ("New Folder", "Ctrl+Shift+N"), LINE, ("Rename", "F2"), ("Properties", "Alt+Enter"), LINE, ("Close Tab", "Ctrl+W"), ("Close Window", "close")]),
    EDIT,
    ("View", &[("Large Icons", "Ctrl+Shift+2"), ("List", "Ctrl+Shift+5"), ("Details", "Ctrl+Shift+6"), LINE, ("Refresh", "F5"), ("Full Screen", "F11")]),
    ("Navigate", &[("Back", "Alt+Left"), ("Forward", "Alt+Right"), ("Up One Folder", "Alt+Up")]),
    GO,
];
const BROWSER: &[Menu] = &[
    ("File", &[("New Tab", "Ctrl+T"), ("New Window", "Ctrl+N"), ("New Private Window", "Ctrl+Shift+N"), ("Reopen Closed Tab", "Ctrl+Shift+T"), LINE, ("Open File", "Ctrl+O"), ("Save Page", "Ctrl+S"), ("Print", "Ctrl+P"), LINE, ("Close Tab", "Ctrl+W"), ("Close Window", "close")]),
    EDIT,
    ("View", &[("Reload", "Ctrl+R"), ("Reload Without Cache", "Ctrl+Shift+R"), LINE, ("Zoom In", "Ctrl+="), ("Zoom Out", "Ctrl+-"), ("Actual Size", "Ctrl+0"), LINE, ("Full Screen", "F11"), ("Developer Tools", "F12")]),
    ("History", &[("Back", "Alt+Left"), ("Forward", "Alt+Right"), LINE, ("Show History", "Ctrl+H"), ("Downloads", "Ctrl+J")]),
    ("Bookmarks", &[("Bookmark This Page", "Ctrl+D"), ("Bookmark Manager", "Ctrl+Shift+O"), ("Show Bookmarks Bar", "Ctrl+Shift+B")]),
    ("Tab", &[("Next Tab", "Ctrl+Tab"), ("Previous Tab", "Ctrl+Shift+Tab"), LINE, ("First Tab", "Ctrl+1"), ("Last Tab", "Ctrl+9")]),
];
const FIREFOX: &[Menu] = &[
    ("File", &[("New Tab", "Ctrl+T"), ("New Window", "Ctrl+N"), ("New Private Window", "Ctrl+Shift+P"), ("Reopen Closed Tab", "Ctrl+Shift+T"), LINE, ("Open File", "Ctrl+O"), ("Save Page", "Ctrl+S"), ("Print", "Ctrl+P"), LINE, ("Close Tab", "Ctrl+W"), ("Close Window", "close")]),
    EDIT, BROWSER[2], BROWSER[3],
    ("Bookmarks", &[("Bookmark This Page", "Ctrl+D"), ("Bookmark Manager", "Ctrl+Shift+O")]),
    ("Tab", &[("Next Tab", "Ctrl+Tab"), ("Previous Tab", "Ctrl+Shift+Tab")]),
];
// In a terminal plain Ctrl+C stops the running program, so copying needs Shift.
const TERMINAL_EDIT: Menu = ("Edit", &[("Copy", "Ctrl+Shift+C"), ("Paste", "Ctrl+Shift+V")]);
const TERMINAL: &[Menu] = &[
    ("Shell", &[("New Tab", "Ctrl+Shift+T"), ("New Window", "Ctrl+Shift+N"), ("Split Pane", "Alt+Shift+D"), LINE, ("Close Pane", "Ctrl+Shift+W"), ("Close Window", "close")]),
    ("Edit", &[("Copy", "Ctrl+Shift+C"), ("Paste", "Ctrl+Shift+V"), ("Select All", "Ctrl+Shift+A"), ("Find", "Ctrl+Shift+F")]),
    ("View", &[("Zoom In", "Ctrl+="), ("Zoom Out", "Ctrl+-"), ("Actual Size", "Ctrl+0"), LINE, ("Command Palette", "Ctrl+Shift+P"), ("Full Screen", "F11"), LINE, ("Settings", "Ctrl+,")]),
    ("Tab", &[("Next Tab", "Ctrl+Tab"), ("Previous Tab", "Ctrl+Shift+Tab")]),
];
const PLAIN_TERMINAL: &[Menu] = &[("File", &[("Close Window", "close")]), TERMINAL_EDIT];
const CODE: &[Menu] = &[
    ("File", &[("New File", "Ctrl+N"), ("New Window", "Ctrl+Shift+N"), ("Open File", "Ctrl+O"), LINE, ("Save", "Ctrl+S"), ("Save As", "Ctrl+Shift+S"), LINE, ("Settings", "Ctrl+,"), ("Close Editor", "Ctrl+W"), ("Close Window", "close")]),
    ("Edit", &[("Undo", "Ctrl+Z"), ("Redo", "Ctrl+Y"), LINE, ("Cut", "Ctrl+X"), ("Copy", "Ctrl+C"), ("Paste", "Ctrl+V"), LINE, ("Find", "Ctrl+F"), ("Replace", "Ctrl+H"), ("Find in Files", "Ctrl+Shift+F"), LINE, ("Toggle Comment", "Ctrl+/")]),
    ("View", &[("Command Palette", "Ctrl+Shift+P"), LINE, ("Explorer", "Ctrl+Shift+E"), ("Source Control", "Ctrl+Shift+G"), ("Extensions", "Ctrl+Shift+X"), ("Side Bar", "Ctrl+B"), ("Terminal", "Ctrl+`"), LINE, ("Zoom In", "Ctrl+="), ("Zoom Out", "Ctrl+-"), ("Full Screen", "F11")]),
    ("Go", &[("Back", "Alt+Left"), ("Forward", "Alt+Right"), LINE, ("Go to File", "Ctrl+P"), ("Go to Symbol", "Ctrl+Shift+O"), ("Go to Line", "Ctrl+G"), ("Go to Definition", "F12")]),
    ("Run", &[("Start Debugging", "F5"), ("Run Without Debugging", "Ctrl+F5"), ("Toggle Breakpoint", "F9")]),
];
const SLACK: &[Menu] = &[
    ("File", &[("New Message", "Ctrl+N"), ("Preferences", "Ctrl+,"), LINE, ("Close Window", "close")]),
    EDIT,
    ("View", &[("Reload", "Ctrl+R"), LINE, ("Zoom In", "Ctrl+="), ("Zoom Out", "Ctrl+-"), ("Actual Size", "Ctrl+0")]),
    ("Go", &[("Jump To", "Ctrl+K"), LINE, ("All Unreads", "Ctrl+Shift+A"), ("Threads", "Ctrl+Shift+T"), ("Direct Messages", "Ctrl+Shift+K"), LINE, ("Back", "Alt+Left"), ("Forward", "Alt+Right")]),
];
const DOCUMENT: &[Menu] = &[("File", &[("New", "Ctrl+N"), ("Open", "Ctrl+O"), LINE, ("Save", "Ctrl+S"), ("Print", "Ctrl+P"), LINE, ("Close Window", "close")]), EDIT];
const OTHER: &[Menu] = &[("File", &[("Close Window", "close")]), EDIT];

fn known(key: &str, class: &str) -> &'static [Menu] {
    match key {
        _ if class == "ConsoleWindowClass" => PLAIN_TERMINAL, // its exe is whatever runs inside
        "" => DESKTOP,
        "explorer.exe" => EXPLORER,
        "brave.exe" | "chrome.exe" | "msedge.exe" => BROWSER,
        "firefox.exe" => FIREFOX,
        "windowsterminal.exe" => TERMINAL,
        "termius.exe" | "mintty.exe" | "putty.exe" | "alacritty.exe" | "wezterm-gui.exe" | "msrdc.exe" => PLAIN_TERMINAL,
        "code.exe" | "cursor.exe" | "antigravity.exe" => CODE,
        "slack.exe" => SLACK,
        "notepad.exe" | "winword.exe" | "excel.exe" | "powerpnt.exe" | "mspaint.exe" => DOCUMENT,
        _ => OTHER,
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Pick { Command(u32), Position(isize, usize), Do(&'static str), Hide, Others, Quit, Keep, Minimize, Zoom, Half(VIRTUAL_KEY), Raise, Window(isize) }

#[derive(Default, Clone)]
struct Front { hwnd: isize, key: String, name: String, native: Option<isize>, tops: Vec<(String, usize)> } // usize: position in the app's own menu

pub struct Menus { front: RefCell<Front>, keep: RefCell<Vec<String>>, file: PathBuf }

fn hm(m: isize) -> HMENU { HMENU(m as _) }
fn plain(s: &str) -> String { s.split('\t').next().unwrap_or("").replace("&&", "\u{1}").replace('&', "").replace('\u{1}', "&").trim().into() }

struct Entry { text: String, kind: MENU_ITEM_TYPE, state: MENU_ITEM_STATE, id: u32, sub: HMENU }

/// Reads one line of any app's menu; Windows shares menus between programs.
fn entry(m: HMENU, at: usize) -> Option<Entry> {
    unsafe {
        let mut b = [0u16; 512];
        let mut i = MENUITEMINFOW { cbSize: size_of::<MENUITEMINFOW>() as u32, fMask: MIIM_STRING | MIIM_FTYPE | MIIM_STATE | MIIM_ID | MIIM_SUBMENU, dwTypeData: PWSTR(b.as_mut_ptr()), cch: 511, ..Default::default() };
        GetMenuItemInfoW(m, at as u32, true, &mut i).ok()?;
        let n = if i.dwTypeData.0 == b.as_mut_ptr() { b.iter().position(|c| *c == 0).unwrap_or(0) } else { 0 };
        Some(Entry { text: String::from_utf16_lossy(&b[..n]), kind: i.fType, state: i.fState, id: i.wID, sub: i.hSubMenu })
    }
}
fn entries(m: HMENU) -> Vec<Entry> { (0..unsafe { GetMenuItemCount(Some(m)) }.max(0) as usize).filter_map(|n| entry(m, n)).collect() }

/// Menus an app paints itself may have no text to read; those stay where they are.
fn readable(m: HMENU) -> bool {
    let blank = |v: &[Entry]| v.iter().any(|e| e.kind.contains(MFT_OWNERDRAW) && !e.kind.contains(MFT_SEPARATOR) && e.text.trim().is_empty());
    let tops = entries(m);
    tops.iter().filter(|e| !e.text.trim().is_empty()).count() > 1 && !blank(&tops) && !tops.iter().any(|t| !t.sub.is_invalid() && blank(&entries(t.sub)))
}

fn taken(h: HWND) -> Option<isize> {
    let m = HMENU(unsafe { GetPropW(h, PROP) }.0);
    if m.is_invalid() { return None; }
    if unsafe { IsMenu(m) }.as_bool() { return Some(m.0 as isize); }
    unsafe { let _ = RemovePropW(h, PROP); }
    None
}

/// Changes an app's own menu. On a thread, because the app has to answer and may be busy.
fn set_menu(h: HWND, m: Option<isize>) -> std::thread::JoinHandle<()> {
    let h = h.0 as isize;
    std::thread::spawn(move || unsafe {
        let h = HWND(h as _);
        if !IsHungAppWindow(h).as_bool() { let _ = SetMenu(h, m.map(hm)); }
    })
}

fn give_back(h: HWND) -> Option<std::thread::JoinHandle<()>> {
    let m = taken(h)?;
    unsafe {
        let _ = RemovePropW(h, PROP);
        GetMenu(h).is_invalid().then(|| set_menu(h, Some(m))) // the app may have put up a new one meanwhile
    }
}

/// Every app gets its menu back: when we quit, and from `--quit` in case we were killed.
pub fn restore_all() {
    unsafe extern "system" fn each(h: HWND, l: LPARAM) -> BOOL {
        unsafe { (*(l.0 as *mut Vec<HWND>)).push(h) }
        TRUE
    }
    let mut hs: Vec<HWND> = vec![];
    unsafe { let _ = EnumWindows(Some(each), LPARAM(&mut hs as *mut _ as isize)); }
    let jobs: Vec<_> = hs.into_iter().filter_map(give_back).collect();
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(1) && jobs.iter().any(|j| !j.is_finished()) { std::thread::sleep(Duration::from_millis(5)); }
}

/// "Ctrl+Shift+T" as virtual keys, in the order they go down.
fn keys(s: &str) -> Option<Vec<VIRTUAL_KEY>> {
    s.split('+').map(|k| Some(match k {
        "Ctrl" => VK_CONTROL, "Shift" => VK_SHIFT, "Alt" => VK_MENU, "Win" => VK_LWIN,
        "Left" => VK_LEFT, "Right" => VK_RIGHT, "Up" => VK_UP, "Enter" => VK_RETURN, "Tab" => VK_TAB,
        f if f.len() > 1 => VIRTUAL_KEY(VK_F1.0 + f.strip_prefix('F')?.parse::<u16>().ok().filter(|n| (1..=12).contains(n))? - 1),
        c => match unsafe { VkKeyScanW(c.encode_utf16().next()?) } { -1 => return None, v => VIRTUAL_KEY(v as u16 & 0xff) },
    })).collect()
}
fn press(ks: &[VIRTUAL_KEY]) {
    let ev = |k: VIRTUAL_KEY, up: bool| {
        let mut f = if up { KEYEVENTF_KEYUP } else { Default::default() };
        if matches!(k, VK_LEFT | VK_RIGHT | VK_UP | VK_LWIN) { f |= KEYEVENTF_EXTENDEDKEY; } // or they count as the number pad
        INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: k, dwFlags: f, ..Default::default() } } }
    };
    let all: Vec<INPUT> = ks.iter().map(|k| ev(*k, false)).chain(ks.iter().rev().map(|k| ev(*k, true))).collect();
    unsafe { SendInput(&all, size_of::<INPUT>() as i32); }
}

/// Copies an app's menu into one of ours. The app is told first, so it can tick, grey out and fill in its lines.
fn copy(app: HWND, from: HMENU, at: usize, by_position: bool, usable: bool, depth: u32, picks: &mut Vec<Pick>) -> Result<HMENU> {
    unsafe {
        let m = CreatePopupMenu()?;
        if usable { SendMessageTimeoutW(app, WM_INITMENUPOPUP, WPARAM(from.0 as usize), LPARAM(at as isize), SMTO_ABORTIFHUNG, 250, None); }
        for (n, e) in entries(from).into_iter().enumerate() {
            if e.kind.contains(MFT_SEPARATOR) { let _ = AppendMenuW(m, MF_SEPARATOR, 0, None); continue; }
            let text = HSTRING::from(if e.text.is_empty() { "\u{2013}" } else { &e.text });
            let mut f = MF_STRING;
            if !usable || e.state.0 & MFS_DISABLED.0 != 0 { f |= MF_GRAYED; }
            if e.state.0 & MFS_CHECKED.0 != 0 { f |= MF_CHECKED; }
            if !e.sub.is_invalid() && depth < 5 {
                let sub = copy(app, e.sub, n, by_position, usable, depth + 1, picks)?;
                let _ = AppendMenuW(m, f | MF_POPUP, sub.0 as usize, &text);
            } else {
                picks.push(if by_position { Pick::Position(from.0 as isize, n) } else { Pick::Command(e.id) });
                let _ = AppendMenuW(m, f, picks.len(), &text);
            }
        }
        Ok(m)
    }
}

fn build(items: &[(String, Option<Pick>, bool)], picks: &mut Vec<Pick>) -> Result<HMENU> {
    unsafe {
        let m = CreatePopupMenu()?;
        for (text, pick, ticked) in items {
            let Some(p) = pick else { let _ = AppendMenuW(m, MF_SEPARATOR, 0, None); continue };
            picks.push(*p);
            let _ = AppendMenuW(m, if *ticked { MF_STRING | MF_CHECKED } else { MF_STRING }, picks.len(), &HSTRING::from(text.as_str()));
        }
        Ok(m)
    }
}

impl Menus {
    pub fn new(file: PathBuf) -> Menus {
        let keep = std::fs::read_to_string(&file).unwrap_or_default().lines().map(|l| l.trim().to_lowercase()).filter(|l| !l.is_empty()).collect();
        Menus { front: Default::default(), keep: RefCell::new(keep), file }
    }

    /// Titles for the bar. `hwnd` is the front app's window, null on the desktop.
    pub fn look(&self, hwnd: HWND, name: &str, target: &str) -> Vec<String> {
        let desktop = hwnd.is_invalid();
        // Windows lets nobody steer an administrator's window from outside, so its menu stays put.
        if !desktop && !sys::reachable(hwnd) { self.front.take(); return vec![]; }
        let key = if desktop { String::new() } else { sys::key_of(target) };
        let keep = self.keep.borrow().contains(&key);
        let mut native = None;
        if !desktop {
            let own = unsafe { GetMenu(hwnd) };
            native = if own.is_invalid() { taken(hwnd) } else { readable(own).then_some(own.0 as isize) };
            if keep { give_back(hwnd); }
            else if let (false, Some(m)) = (own.is_invalid(), native) {
                unsafe { if SetPropW(hwnd, PROP, Some(HANDLE(m as _))).is_ok() { set_menu(hwnd, None); } }
            }
        }
        let mut tops: Vec<(String, usize)> = match native {
            Some(m) => entries(hm(m)).iter().enumerate().map(|(n, e)| (plain(&e.text), n)).filter(|t| !t.0.is_empty()).collect(),
            None => known(&key, &sys::class_of(hwnd)).iter().enumerate().map(|(n, m)| (m.0.to_string(), n)).collect(),
        };
        if !desktop && !tops.iter().any(|t| t.0 == "Window") { tops.push(("Window".into(), usize::MAX)); }
        let titles = tops.iter().map(|t| t.0.clone()).collect();
        self.front.replace(Front { hwnd: hwnd.0 as isize, key, name: name.into(), native, tops });
        titles
    }

    /// Opens menu `n` (0 is the app's name) below `at`. Returns once it has closed and the choice is carried out.
    pub fn open(&self, n: usize, owner: HWND, at: POINT) {
        let f = self.front.borrow().clone(); // the bar keeps updating while the menu is open
        let app = HWND(f.hwnd as _);
        let mut picks = vec![];
        let Ok(m) = self.popup(&f, n, &mut picks) else { return };
        unsafe {
            let before = GetForegroundWindow();
            let _ = SetForegroundWindow(owner); // otherwise the menu won't close on an outside click
            let r = TrackPopupMenu(m, TPM_RETURNCMD | TPM_LEFTALIGN | TPM_TOPALIGN, at.x, at.y, None, owner, None).0 as usize;
            let _ = DestroyMenu(m);
            // A dialog of the app keeps the focus it had.
            let back = if f.hwnd == 0 || GetAncestor(before, GA_ROOTOWNER) == app { before } else { app };
            if GetForegroundWindow() == owner { let _ = SetForegroundWindow(back); }
            if let Some(p) = r.checked_sub(1).and_then(|r| picks.get(r)) { self.act(*p, &f, back); }
        }
    }

    fn popup(&self, f: &Front, n: usize, picks: &mut Vec<Pick>) -> Result<HMENU> {
        let app = HWND(f.hwnd as _);
        let line = || (String::new(), None, false);
        let item = |s: &str, p: Pick| (s.to_string(), Some(p), false);
        if n == 0 {
            if f.hwnd == 0 { return build(&[item("Settings", Pick::Do("go:ms-settings:")), item("Task Manager", Pick::Do("go:taskmgr.exe"))], picks); }
            let name = f.name.replace('&', "&&");
            let mut v = vec![item(&format!("Hide {name}"), Pick::Hide), item("Hide Others", Pick::Others), line()];
            if f.native.is_some() {
                v.push(("Keep Menu in Window".into(), Some(Pick::Keep), self.keep.borrow().contains(&f.key)));
                v.push(line());
            }
            v.push(item(&format!("Quit {name}"), Pick::Quit));
            return build(&v, picks);
        }
        let top = f.tops.get(n - 1).ok_or(E_FAIL)?.1;
        if top == usize::MAX {
            let mut v = vec![item("Minimize", Pick::Minimize), item(if unsafe { IsZoomed(app) }.as_bool() { "Restore Size" } else { "Zoom" }, Pick::Zoom), line(),
                item("Left Half\tWin+Left", Pick::Half(VK_LEFT)), item("Right Half\tWin+Right", Pick::Half(VK_RIGHT)), line(), item("Bring All to Front", Pick::Raise), line()];
            for w in self.siblings(f) {
                let t: String = sys::text_of(w).chars().take(60).collect();
                v.push((t.replace('&', "&&"), Some(Pick::Window(w.0 as isize)), w == app));
            }
            return build(&v, picks);
        }
        let Some(native) = f.native.map(hm) else {
            let v: Vec<_> = known(&f.key, &sys::class_of(app)).get(top).ok_or(E_FAIL)?.1.iter().map(|(label, does)| match *label {
                "" => line(),
                l if *does == "close" || does.starts_with("go:") => item(l, Pick::Do(does)),
                l => item(&format!("{l}\t{does}"), Pick::Do(does)),
            }).collect();
            return build(&v, picks);
        };
        unsafe {
            let usable = IsWindowEnabled(app).as_bool(); // not while one of its dialogs is waiting for an answer
            let mut info = MENUINFO { cbSize: size_of::<MENUINFO>() as u32, fMask: MIM_STYLE, ..Default::default() };
            let _ = GetMenuInfo(native, &mut info);
            if usable { SendMessageTimeoutW(app, WM_INITMENU, WPARAM(native.0 as usize), LPARAM(0), SMTO_ABORTIFHUNG, 250, None); }
            let by_position = info.dwStyle.contains(MNS_NOTIFYBYPOS);
            let e = entry(native, top).ok_or(E_FAIL)?;
            if !e.sub.is_invalid() { return copy(app, e.sub, top, by_position, usable, 0, picks); }
            let p = if by_position { Pick::Position(native.0 as isize, top) } else { Pick::Command(e.id) }; // a title that is itself a command
            build(&[item(&e.text, p)], picks)
        }
    }

    fn siblings(&self, f: &Front) -> Vec<HWND> {
        sys::windows().into_iter().filter(|w| w.here && w.key == f.key).map(|w| w.hwnd).collect()
    }

    fn act(&self, p: Pick, f: &Front, back: HWND) {
        let app = HWND(f.hwnd as _);
        let post = |h: HWND, m: u32, w: usize, l: isize| unsafe { let _ = PostMessageW(Some(h), m, WPARAM(w), LPARAM(l)); };
        let show = |h: HWND, how: SHOW_WINDOW_CMD| unsafe { let _ = ShowWindowAsync(h, how); };
        // Keys go to whatever is in front, so only press them once the app really is.
        let send = |s: &str| {
            let t = Instant::now();
            while unsafe { GetForegroundWindow() } != back {
                if t.elapsed() > Duration::from_millis(400) { return; }
                std::thread::sleep(Duration::from_millis(5));
            }
            if let Some(k) = keys(s) { press(&k); }
        };
        match p {
            Pick::Command(id) => post(app, WM_COMMAND, id as usize & 0xffff, 0),
            Pick::Position(m, n) => post(app, WM_MENUCOMMAND, n, m),
            Pick::Do("close") => post(app, WM_CLOSE, 0, 0),
            Pick::Do(s) => match s.strip_prefix("go:") { Some(t) => sys::launch(t), None => send(s) },
            Pick::Hide => for w in self.siblings(f) { show(w, SW_MINIMIZE); },
            Pick::Others => for w in sys::windows() { if w.here && w.key != f.key { show(w.hwnd, SW_SHOWMINNOACTIVE); } },
            Pick::Quit => for w in self.siblings(f) { post(w, WM_CLOSE, 0, 0); },
            Pick::Keep => {
                let mut k = self.keep.borrow_mut();
                if k.contains(&f.key) { k.retain(|x| *x != f.key); } else { k.push(f.key.clone()); for w in self.siblings(f) { give_back(w); } }
                if let Err(e) = std::fs::write(&self.file, k.join("\n")) { eprintln!("menu choice not saved: {e}"); }
            }
            Pick::Minimize => show(app, SW_MINIMIZE),
            Pick::Zoom => show(app, if unsafe { IsZoomed(app) }.as_bool() { SW_RESTORE } else { SW_MAXIMIZE }),
            Pick::Half(k) => send(if k == VK_LEFT { "Win+Left" } else { "Win+Right" }),
            Pick::Raise => sys::raise_all(&self.siblings(f)),
            Pick::Window(w) => sys::focus(HWND(w as _)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Mutex, atomic::{AtomicUsize, Ordering::SeqCst}};

    #[test]
    fn every_shortcut_is_understood() {
        for set in [DESKTOP, EXPLORER, BROWSER, FIREFOX, TERMINAL, PLAIN_TERMINAL, CODE, SLACK, DOCUMENT, OTHER] {
            for (label, does) in set.iter().flat_map(|m| m.1) {
                assert!(label.is_empty() || *does == "close" || does.starts_with("go:") || keys(does).is_some(), "{label}: {does}");
            }
        }
        assert_eq!(keys("Ctrl+Shift+T").unwrap(), [VK_CONTROL, VK_SHIFT, VK_T]);
        assert_eq!(keys("Alt+F12").unwrap(), [VK_MENU, VK_F12]);
        assert_eq!(keys("Ctrl+F99"), None);
    }
    #[test]
    fn terminals_never_get_plain_ctrl_c() {
        for (key, class) in [("windowsterminal.exe", ""), ("termius.exe", ""), ("powershell.exe", "ConsoleWindowClass")] {
            assert!(known(key, class).iter().flat_map(|m| m.1).all(|i| !matches!(i.1, "Ctrl+C" | "Ctrl+V" | "Ctrl+Z" | "Ctrl+W")), "{key}");
        }
    }
    #[test]
    fn titles_lose_their_marks() {
        assert_eq!(plain("&File"), "File");
        assert_eq!(plain("Save && E&xit\tAlt+F4"), "Save & Exit");
    }

    static GOT: AtomicUsize = AtomicUsize::new(0);
    static ASKED: Mutex<Vec<usize>> = Mutex::new(vec![]);
    unsafe extern "system" fn app(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        match m {
            WM_COMMAND => GOT.store(w.0, SeqCst),
            WM_INITMENUPOPUP => { ASKED.lock().unwrap().push(w.0); unsafe { CheckMenuItem(HMENU(w.0 as _), 7, MF_CHECKED.0); } }
            _ => {}
        }
        unsafe { DefWindowProcW(h, m, w, l) }
    }
    /// A window with a real menu: taken off, read, a line chosen, given back. Needs no keys and no focus.
    #[test]
    #[ignore]
    fn live_native() {
        unsafe {
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(app), lpszClassName: w!("menu_test"), ..Default::default() });
            let (bar, file) = (CreateMenu().unwrap(), CreatePopupMenu().unwrap());
            AppendMenuW(file, MF_STRING, 7, w!("&Open\tCtrl+O")).unwrap();
            AppendMenuW(file, MF_STRING | MF_GRAYED, 8, w!("&Save")).unwrap();
            AppendMenuW(bar, MF_POPUP, file.0 as usize, w!("&File")).unwrap();
            AppendMenuW(bar, MF_STRING, 9, w!("&Help")).unwrap();
            let h = CreateWindowExW(WS_EX_NOACTIVATE, w!("menu_test"), w!("Menu test"), WS_OVERLAPPEDWINDOW, 2500, 300, 400, 200, None, Some(bar), None, None).unwrap();
            let pump = || { let (t, mut m) = (Instant::now(), MSG::default()); while t.elapsed() < Duration::from_millis(200) { while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() { DispatchMessageW(&m); } std::thread::sleep(Duration::from_millis(2)); } };
            let dir = std::env::temp_dir().join(format!("dc_menu_{}", std::process::id()));
            let menus = Menus::new(dir.clone());
            assert_eq!(menus.look(h, "Test", "C:\\x\\test.exe"), ["File", "Help", "Window"]);
            pump();
            assert!(GetMenu(h).is_invalid(), "menu left the window");
            assert_eq!(menus.look(h, "Test", "C:\\x\\test.exe"), ["File", "Help", "Window"]);
            let f = menus.front.borrow().clone();
            let mut picks = vec![];
            let m = menus.popup(&f, 1, &mut picks).unwrap();
            assert_eq!(*ASKED.lock().unwrap(), [file.0 as usize]);
            let (open, save) = (entry(m, 0).unwrap(), entry(m, 1).unwrap());
            assert!(open.text == "&Open\tCtrl+O" && open.state.contains(MFS_CHECKED) && save.state.0 & MFS_DISABLED.0 != 0);
            let _ = DestroyMenu(m);
            menus.act(picks[0], &f, h);
            pump();
            assert_eq!(GOT.load(SeqCst), 7);
            menus.act(Pick::Keep, &f, h);
            give_back(h); pump();
            assert_eq!(GetMenu(h), bar, "back in the window");
            assert_eq!(menus.look(h, "Test", "C:\\x\\test.exe").len(), 3);
            pump();
            assert_eq!(GetMenu(h), bar, "and it stays there");
            menus.act(Pick::Keep, &f, h);
            menus.look(h, "Test", "C:\\x\\test.exe");
            pump();
            assert!(GetMenu(h).is_invalid());
            give_back(h);
            pump();
            assert_eq!(GetMenu(h), bar);
            let _ = DestroyWindow(h);
            let _ = std::fs::remove_file(dir);
        }
    }
}
