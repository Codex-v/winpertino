//! Files dragged onto the dock: open them with the app underneath, or rest there to bring its windows forward.
use crate::{APP, App, HOVER, sys};
use std::{collections::BTreeMap, ffi::OsString, os::windows::{ffi::OsStringExt, process::CommandExt}, path::{Path, PathBuf}, process::{Command, Stdio}, time::{Duration, Instant}};
use windows::{Win32::{Foundation::*, System::{Com::*, Ole::*, SystemServices::MODIFIERKEYS_FLAGS}, UI::{Shell::{Common::ITEMIDLIST, *}, WindowsAndMessaging::*}}, core::*};

const REST: Duration = Duration::from_millis(700);

/// How an app takes files. Nothing means the drop is refused.
#[derive(Debug, PartialEq)]
pub enum Opener { Folder, Store(String), Exe, Nothing }

/// Terminals ignore a file name, and the others would run or import the file instead of opening it.
const REFUSE: [&str; 28] = ["windowsterminal.exe", "wt.exe", "cmd.exe", "powershell.exe", "pwsh.exe", "powershell_ise.exe", "conhost.exe", "openconsole.exe", "mintty.exe", "git-bash.exe", "bash.exe", "wsl.exe",
    "alacritty.exe", "wezterm-gui.exe", "python.exe", "pythonw.exe", "py.exe", "pyw.exe", "node.exe", "electron.exe", "java.exe", "javaw.exe", "wscript.exe", "cscript.exe", "mshta.exe", "rundll32.exe", "mmc.exe", "regedit.exe"];

pub fn opener(target: &str, key: &str) -> Opener {
    let name = sys::key_of(target);
    if REFUSE.contains(&key) || REFUSE.contains(&name.as_str()) { return Opener::Nothing; }
    if let Some(id) = target.strip_prefix("shell:AppsFolder\\") {
        let closed = ["microsoft.windowsterminal", "canonicalgroup", "windows.immersivecontrolpanel"].iter().any(|p| name.starts_with(p));
        return if id.contains('!') && !closed { Opener::Store(id.into()) } else { Opener::Nothing }; // only packaged ids have a '!'
    }
    if name == "explorer.exe" { Opener::Folder } else if name.ends_with(".exe") && Path::new(target).is_absolute() { Opener::Exe } else { Opener::Nothing }
}

/// Only full paths that Windows itself would allow. They start with a drive or \\server, so none can look like an option.
fn safe(p: &Path) -> bool {
    let s = p.to_string_lossy();
    let b = s.as_bytes();
    let drive = b.len() > 2 && b[0].is_ascii_alphabetic() && &b[1..3] == b":\\";
    let share = b.len() > 2 && s.starts_with("\\\\") && !b"\\./?".contains(&b[2]);
    (drive || share) && !s.chars().any(|c| c < ' ' || "\"*?<>|".contains(c))
}

/// Quoted for the command line as the shell's own "%1" is. Backslashes before the closing quote must be doubled.
fn quote(p: &Path) -> OsString {
    let tail = p.to_string_lossy().chars().rev().take_while(|c| *c == '\\').count();
    let mut q = OsString::from("\"");
    q.push(p);
    q.push("\\".repeat(tail) + "\"");
    q
}

fn line(files: &[PathBuf]) -> OsString { files.iter().map(|f| quote(f)).collect::<Vec<_>>().join(" ".as_ref()) }

const FILES: FORMATETC = FORMATETC { cfFormat: CF_HDROP.0, ptd: std::ptr::null_mut(), dwAspect: DVASPECT_CONTENT.0, lindex: -1, tymed: TYMED_HGLOBAL.0 as u32 };

/// The dropped paths; empty if any of them is unsafe. This can run other messages, so hold no borrows.
fn paths(data: &IDataObject) -> Vec<PathBuf> {
    unsafe {
        let Ok(mut m) = data.GetData(&FILES) else { return vec![] };
        let list = HDROP(m.u.hGlobal.0);
        let found: Vec<PathBuf> = (0..DragQueryFileW(list, u32::MAX, None)).map(|n| {
            let mut b = vec![0u16; DragQueryFileW(list, n, None) as usize + 1];
            let len = DragQueryFileW(list, n, Some(&mut b)) as usize;
            OsString::from_wide(&b[..len]).into()
        }).collect();
        ReleaseStgMedium(&mut m);
        if found.iter().all(|p| safe(p)) { found } else { vec![] }
    }
}

struct Pidl(*mut ITEMIDLIST);
impl Pidl {
    fn new(p: &Path) -> Result<Pidl> {
        let mut id = std::ptr::null_mut();
        unsafe { SHParseDisplayName(&HSTRING::from(p.as_os_str()), None, &mut id, 0, None)?; }
        Ok(Pidl(id))
    }
}
impl Drop for Pidl { fn drop(&mut self) { unsafe { ILFree(Some(self.0)) } } }

/// Slow (starts apps, touches network folders), so never call it on the UI thread.
fn open(how: &Opener, target: &str, files: &[PathBuf]) -> Result<()> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        match how {
            Opener::Folder => {
                let mut folders: BTreeMap<Option<&Path>, Vec<&PathBuf>> = BTreeMap::new();
                for f in files { folders.entry(f.parent()).or_default().push(f); }
                for (folder, files) in folders.into_iter().take(5) { // search results can come from hundreds of folders
                    let ids = files.iter().map(|f| Pidl::new(f)).collect::<Result<Vec<_>>>()?;
                    match folder {
                        Some(dir) => SHOpenFolderAndSelectItems(Pidl::new(dir)?.0, Some(&ids.iter().map(|i| ILFindLastID(i.0) as *const _).collect::<Vec<_>>()), 0)?,
                        None => SHOpenFolderAndSelectItems(ids[0].0, None, 0)?, // a whole drive
                    }
                }
            }
            Opener::Store(id) => {
                let ids = files.iter().map(|f| Pidl::new(f)).collect::<Result<Vec<_>>>()?;
                let items = SHCreateShellItemArrayFromIDLists(&ids.iter().map(|i| i.0 as *const _).collect::<Vec<_>>())?;
                let apps: IApplicationActivationManager = CoCreateInstance(&ApplicationActivationManager, None, CLSCTX_ALL)?;
                let _ = CoAllowSetForegroundWindow(&apps, None);
                let id = HSTRING::from(id.as_str());
                // That only works for true UWP apps. Desktop programs from the Store take a command line, like any exe.
                apps.ActivateForFile(&id, &items, w!("open")).or_else(|_| apps.ActivateApplication(&id, &HSTRING::from(line(files).as_os_str()), AO_NONE))?;
            }
            // ponytail: one command line, so past 32,000 characters (hundreds of files) it fails; split it if that ever matters
            Opener::Exe => {
                let mut c = Command::new(target);
                c.raw_arg(line(files));
                if let Some(dir) = Path::new(target).parent() { c.current_dir(dir); }
                c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn()?;
            }
            Opener::Nothing => {}
        }
        Ok(())
    }
}

/// Windows forward without focus: it refuses focus to a background app during a drag, and flashes the window instead.
fn bring(wins: &[(HWND, bool)]) {
    unsafe {
        let here: Vec<HWND> = wins.iter().filter(|w| w.1).map(|w| w.0).collect();
        let open: Vec<HWND> = here.iter().copied().filter(|h| !IsIconic(*h).as_bool()).collect();
        let wins = if open.is_empty() { here.into_iter().take(1).inspect(|h| { let _ = ShowWindowAsync(*h, SW_RESTORE); }).collect() } else { open };
        for h in wins.into_iter().rev() {
            if GetWindowLongPtrW(h, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0 != 0 { continue; }
            for layer in [HWND_TOPMOST, HWND_NOTOPMOST] { // the second leaves it above every ordinary window
                let _ = SetWindowPos(h, Some(layer), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS);
            }
        }
    }
}

/// Never MOVE: the source would delete the original.
fn effect(allowed: DROPEFFECT) -> DROPEFFECT {
    [DROPEFFECT_COPY, DROPEFFECT_LINK].into_iter().find(|e| allowed.contains(*e)).unwrap_or(DROPEFFECT_NONE)
}

impl App {
    /// Files are over one of our windows, at a screen position. Returns what a drop there would do.
    fn drag_over(&self, hwnd: HWND, p: POINT, allowed: DROPEFFECT) -> DROPEFFECT {
        if !self.dock.dragging.replace(true) {
            if self.preview.visible() { self.close_preview(); }
            self.rested.set((None, None));
        }
        if let Some(n) = self.screens.iter().position(|s| s.edge == hwnd) { self.move_dock(n); return DROPEFFECT_NONE; }
        let mut r = RECT::default();
        unsafe { let _ = GetWindowRect(hwnd, &mut r); }
        self.track(Some(((p.x - r.left) as f32, (p.y - r.top) as f32)));
        match self.dock.hover.get().then(|| self.dock.app()).flatten() {
            Some((key, target, _)) if opener(&target, &key) != Opener::Nothing => effect(allowed),
            _ => DROPEFFECT_NONE,
        }
    }

    /// Stands in for the previews while files are dragged: resting on an icon brings its windows forward.
    pub fn spring(&self, over: bool) {
        let icon = over.then(|| self.dock.under()).flatten();
        let (was, since) = self.rested.get();
        if icon != was { self.rested.set((icon, Some(Instant::now()))); }
        else if since.is_some_and(|s| s.elapsed() > REST) {
            self.rested.set((icon, None));
            if let Some((_, _, wins)) = self.dock.app() { bring(&wins); }
        }
    }

    fn drag_end(&self) {
        self.dock.dragging.set(false);
        self.dock.hover.set(false);
        self.dock.near.set(false);
        self.rested.set((None, None));
        unsafe { let _ = KillTimer(Some(self.dock.hwnd), HOVER); }
        self.dock.clickable();
        self.check(self.dock.place(&self.g));
    }

    fn dropped(&self, hwnd: HWND, data: &IDataObject, p: POINT, allowed: DROPEFFECT) -> DROPEFFECT {
        let done = self.drag_over(hwnd, p, allowed);
        let app = self.dock.app();
        self.drag_end();
        let (Some((key, target, wins)), true) = (app, done != DROPEFFECT_NONE) else { return DROPEFFECT_NONE };
        let files = paths(data);
        if files.is_empty() { return DROPEFFECT_NONE; }
        let target = sys::pin_target(&target, wins.first().map(|w| w.0)); // Store apps can't be started by exe
        let how = opener(&target, &key);
        if how == Opener::Nothing { return DROPEFFECT_NONE; }
        if how != Opener::Folder { self.dock.bounce(&key); }
        // If the app can't take the files (one that is elevated, or uninstalled), at least show the app.
        std::thread::spawn(move || if open(&how, &target, &files).is_err() && how != Opener::Folder { sys::launch(&target); });
        done
    }
}

#[implement(IDropTarget)]
struct Target { hwnd: HWND, files: std::cell::Cell<bool> }

impl IDropTarget_Impl for Target_Impl {
    fn DragEnter(&self, data: Ref<IDataObject>, keys: MODIFIERKEYS_FLAGS, pt: &POINTL, out: *mut DROPEFFECT) -> Result<()> {
        // Ask only whether there are files: some apps create them when the list is read.
        self.files.set(data.as_ref().is_some_and(|d| unsafe { d.QueryGetData(&FILES) } == S_OK));
        self.DragOver(keys, pt, out)
    }
    fn DragOver(&self, _: MODIFIERKEYS_FLAGS, pt: &POINTL, out: *mut DROPEFFECT) -> Result<()> {
        let Some(out) = (unsafe { out.as_mut() }) else { return Err(E_POINTER.into()) };
        let allowed = std::mem::replace(out, DROPEFFECT_NONE);
        if self.files.get() { APP.with(|a| if let Some(a) = a.get() { *out = a.drag_over(self.hwnd, POINT { x: pt.x, y: pt.y }, allowed); }); }
        Ok(())
    }
    fn DragLeave(&self) -> Result<()> {
        if self.files.replace(false) { APP.with(|a| if let Some(a) = a.get() { a.drag_end(); }); }
        Ok(())
    }
    fn Drop(&self, data: Ref<IDataObject>, _: MODIFIERKEYS_FLAGS, pt: &POINTL, out: *mut DROPEFFECT) -> Result<()> {
        let Some(out) = (unsafe { out.as_mut() }) else { return Err(E_POINTER.into()) };
        let allowed = std::mem::replace(out, DROPEFFECT_NONE);
        if let (true, Some(data)) = (self.files.replace(false), data.as_ref()) {
            APP.with(|a| if let Some(a) = a.get() { *out = a.dropped(self.hwnd, data, POINT { x: pt.x, y: pt.y }, allowed); });
        }
        Ok(())
    }
}

/// Accept files on the dock and on every screen's edge sliver.
pub fn listen(a: &App) -> Result<()> {
    unsafe {
        OleInitialize(None)?;
        for hwnd in a.screens.iter().map(|s| s.edge).chain([a.dock.hwnd]) {
            RegisterDragDrop(hwnd, &IDropTarget::from(Target { hwnd, files: Default::default() }))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Bar, Dock, Gfx, Panel, Preview, Screen, Tip, Tray, bar, dock, panel, proc};
    use std::cell::Cell;
    use windows::Win32::Graphics::Gdi::{COLOR_WINDOW, HBRUSH};

    #[test]
    fn apps_read_back_the_exact_paths() {
        let files = ["C:\\a.txt", "C:\\My Files\\a b.txt", "D:\\", "C:\\two  spaces\\", "\\\\server\\share\\x, y;z&calc^%PATH%'.txt", "C:\\--flag \u{fc}\u{1F600}.txt"];
        let line = format!("app.exe {}", line(&files.map(PathBuf::from)).to_string_lossy());
        unsafe {
            let mut n = 0;
            let a = CommandLineToArgvW(&HSTRING::from(line), &mut n);
            let read: Vec<String> = std::slice::from_raw_parts(a, n as usize)[1..].iter().map(|p| p.to_string().unwrap()).collect();
            assert_eq!(read, files);
        }
    }
    #[test]
    fn names_that_could_be_options_are_refused() {
        for p in ["--flag", "/s", "a.txt", "C:a.txt", "//server/x", "\\\\?\\C:\\a", "\\\\.\\COM1", "C:\\a\" --flag \"b", "C:\\a\nb", "", "http://x"] { assert!(!safe(Path::new(p)), "{p}"); }
        for p in ["C:\\a b.txt", "\\\\server\\share\\a.txt", "z:\\"] { assert!(safe(Path::new(p)), "{p}"); }
    }
    #[test]
    fn each_app_gets_files_its_own_way() {
        let of = |t: &str| opener(t, &sys::key_of(t));
        assert_eq!(of("C:\\Windows\\explorer.exe"), Opener::Folder);
        assert_eq!(of("C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe"), Opener::Exe);
        assert_eq!(of("shell:AppsFolder\\Some.App_x!App"), Opener::Store("Some.App_x!App".into()));
        assert_eq!(opener("shell:AppsFolder\\Microsoft.WindowsTerminal_8wekyb3d8bbwe!App", "windowsterminal.exe"), Opener::Nothing);
        for t in ["shell:AppsFolder\\Microsoft.WindowsTerminal_8wekyb3d8bbwe!App", "shell:AppsFolder\\Chrome", "C:\\x\\Python.exe", "C:\\x\\a.lnk", "C:\\x\\a.bat", "chrome.exe"] { assert_eq!(of(t), Opener::Nothing, "{t}"); }
    }
    #[test]
    fn the_original_is_never_moved() {
        assert_eq!(effect(DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK), DROPEFFECT_COPY);
        assert_eq!(effect(DROPEFFECT_LINK | DROPEFFECT_MOVE), DROPEFFECT_LINK);
        assert_eq!(effect(DROPEFFECT_MOVE), DROPEFFECT_NONE);
    }

    fn files(paths: &[PathBuf]) -> IDataObject {
        let ids: Vec<Pidl> = paths.iter().map(|p| Pidl::new(p).unwrap()).collect();
        unsafe { SHCreateDataObject(Some(Pidl::new(paths[0].parent().unwrap()).unwrap().0), Some(&ids.iter().map(|i| ILFindLastID(i.0) as *const _).collect::<Vec<_>>()), None).unwrap() }
    }
    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join("desktop_custom_drop_test");
        std::fs::create_dir_all(&d).unwrap();
        let f = d.join(name);
        std::fs::write(&f, "x").unwrap();
        f
    }

    /// The whole App with our drop targets, on two pretend screens inside the last monitor. Debug builds only (DC_CURSOR).
    /// DC_ECHO: a program that writes its arguments to echo.txt beside itself. Windows "Drop test A" and "Drop test B" must be open, A covering B.
    /// cargo test live_drop -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_drop() {
        unsafe {
            let g = Gfx::new().unwrap();
            let mon = *sys::monitors().last().unwrap();
            let make = |cls: PCWSTR, x: i32, y: i32, w: i32, h: i32| {
                RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(proc), lpszClassName: cls, hbrBackground: HBRUSH((COLOR_WINDOW.0 + 1) as _), ..Default::default() });
                CreateWindowExW(WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP, cls, w!("t"), WS_POPUP, x, y, w, h, None, None, None, None).unwrap()
            };
            let rects = [0, 920].map(|x| RECT { left: mon.left + 40 + x, top: mon.top + 560, right: mon.left + 920 + x, bottom: mon.top + 960 });
            let screens: Vec<Screen> = rects.iter().map(|r| {
                let h = make(w!("dc_test_bar"), r.left, r.top, 880, bar::H as i32);
                Screen { rect: *r, bar: Bar::new(&g, h, 880.0).unwrap(), edge: make(w!("dc_test_edge"), r.left, r.bottom - 1, 880, 1), full: Cell::new(false) }
            }).collect();
            let echo = std::env::var("DC_ECHO").unwrap();
            let pins = [("C:\\Windows\\explorer.exe", "explorer.exe"), (echo.as_str(), "echo.exe"), ("C:\\Windows\\System32\\cmd.exe", "cmd.exe")].map(|(t, k)| (t.to_string(), k.to_string()));
            let dh = make(w!("dc_test_dock"), rects[0].left, rects[0].bottom - dock::H as i32, 880, dock::H as i32);
            let stand_in = make(w!("dc_test_stand_in"), 0, 0, 0, 0);
            let app = App { menus: crate::menu::Menus::new("no such file".into()), next: Cell::new(None), menu_closed: Cell::new(None), switcher: crate::Switcher::new(&g, make(w!("dc_test_switcher"), 0, 0, 10, 10)).unwrap(), preview: Preview::new(&g, make(w!("dc_test_preview"), 0, 0, 10, 10)).unwrap(), rested: Cell::new((None, None)), tip: Tip::new(&g, make(w!("dc_test_tip"), 0, 0, 10, 10)).unwrap(), shell_hook: 1,
                cpu: Default::default(), moves: Default::default(), big: Cell::new(false), panel: Panel::new(&g, make(w!("dc_test_panel"), 0, 0, panel::W as i32, 300)).unwrap(), tray: Tray::new(stand_in, stand_in, "no such file".into()), stand_in,
                dock: Dock::new(&g, dh, 880.0, &pins).unwrap(), screens, dock_on: Cell::new(0), g, pending: Cell::new(false), windows_taskbar: Cell::new(false), app: Default::default(), created: 1 };
            APP.with(|a| { let _ = a.set(app); });
            let a: &'static App = APP.with(|a| std::mem::transmute::<&App, &'static App>(a.get().unwrap()));
            listen(a).unwrap();
            let _ = ShowWindow(dh, SW_SHOWNOACTIVATE);
            let _ = ShowWindow(a.screens[1].edge, SW_SHOWNOACTIVATE);
            let pump = |ms: u64| {
                let (t, mut m, mut last) = (Instant::now(), MSG::default(), Instant::now());
                while t.elapsed().as_millis() < ms as u128 {
                    while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() { DispatchMessageW(&m); }
                    let dt = last.elapsed().as_secs_f32();
                    last = Instant::now();
                    if a.dock.busy() { a.dock.step(&a.g, dt).unwrap(); }
                    std::thread::sleep(Duration::from_millis(8));
                }
            };
            let find = |n: PCWSTR| FindWindowW(None, n).unwrap();
            let (wa, wb) = (find(w!("Drop test A")), find(w!("Drop test B")));
            let win = |h, key: &str| sys::Win { hwnd: h, key: key.into(), target: echo.clone(), here: true };
            a.dock.refresh(&a.g, &[win(wb, "cmd.exe")]).unwrap();
            a.dock.covered.set(false);
            pump(300);

            let targets = [IDropTarget::from(Target { hwnd: dh, files: Default::default() }), IDropTarget::from(Target { hwnd: a.screens[1].edge, files: Default::default() })];
            let icon = |screen: usize, n: usize| POINTL { x: rects[screen].left + (880 - 188) / 2 + 12 + n as i32 * 58 + 24, y: rects[screen].bottom - 40 };
            let at = |p: &POINTL| std::env::set_var("DC_CURSOR", format!("{},{}", p.x, p.y));
            let all = DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK;
            let keys = MODIFIERKEYS_FLAGS(1);
            let (one, two) = (temp("a b & %PATH%.txt"), temp("--flag.txt"));
            let data = files(&[one.clone(), two.clone()]);
            let shot = |name: &str| {
                let out = std::env::temp_dir().join("desktop_custom_drop_test").join(name);
                let script = format!("Add-Type -A System.Drawing;$b=New-Object Drawing.Bitmap 880,220;[Drawing.Graphics]::FromImage($b).CopyFromScreen({},{},0,0,$b.Size);$b.Save('{}')", rects[0].left, rects[0].bottom - 220, out.display());
                let mut c = Command::new("powershell").args(["-NoProfile", "-Command", &script]).spawn().unwrap();
                while c.try_wait().unwrap().is_none() { pump(20); }
            };

            // Explorer would be fine with a drop; echo too; cmd is refused.
            let (dt, edge) = (&targets[0], &targets[1]);
            let over = |p: POINTL| { at(&p); let mut e = all; dt.DragOver(keys, p, &mut e).unwrap(); e };
            let p = icon(0, 0);
            at(&p);
            let mut e = all;
            dt.DragEnter(&data, keys, p, &mut e).unwrap();
            assert_eq!(e, DROPEFFECT_COPY);
            assert_eq!(over(icon(0, 1)), DROPEFFECT_COPY);
            pump(700);
            assert!(a.dock.hover.get() && !a.dock.busy() && !a.preview.visible());
            shot("dock.png");
            let above = || { let mut h = GetTopWindow(None).unwrap(); loop { if h == wa || h == wb { return h; } h = GetWindow(h, GW_HWNDNEXT).unwrap(); } };
            assert!(above() == wa);

            // Resting on a running app brings its window over the other, but not before 700 ms.
            let front = GetForegroundWindow();
            assert_eq!(over(icon(0, 2)), DROPEFFECT_NONE);
            pump(450);
            assert!(above() == wa, "too early");
            pump(600);
            assert!(above() == wb, "not raised");
            assert!(GetWindowLongPtrW(wb, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0 == 0 && !a.preview.visible());
            println!("took focus: {}", front != wb && GetForegroundWindow() == wb);
            // The same for a minimized window, which comes back maximized if it was.
            let _ = ShowWindowAsync(wb, SW_MINIMIZE);
            over(icon(0, 1));
            pump(500);
            assert!(IsIconic(wb).as_bool());
            over(icon(0, 2));
            pump(1300);
            assert!(!IsIconic(wb).as_bool() && above() == wb, "not restored");
            println!("took focus when restored: {}", GetForegroundWindow() == wb);

            // Leaving clears everything, even with the cursor still there.
            dt.DragLeave().unwrap();
            assert!(!a.dock.hover.get() && !a.dock.near.get() && !a.dock.dragging.get());
            pump(600);
            assert!(!a.dock.busy());

            // Something that isn't files is ignored.
            let mut e = all;
            dt.DragEnter(None, keys, icon(0, 1), &mut e).unwrap();
            assert!(e == DROPEFFECT_NONE && !a.dock.hover.get());

            // Dropping opens both files with the program, names intact.
            let heard = Path::new(&echo).with_file_name("echo.txt");
            let _ = std::fs::remove_file(&heard);
            let p = icon(0, 1);
            at(&p);
            let mut e = all;
            dt.DragEnter(&data, keys, p, &mut e).unwrap();
            e = all;
            dt.Drop(&data, keys, p, &mut e).unwrap();
            assert_eq!(e, DROPEFFECT_COPY);
            pump(1500);
            assert_eq!(std::fs::read_to_string(&heard).unwrap().lines().collect::<Vec<_>>(), [one.to_str().unwrap(), two.to_str().unwrap()]);
            assert!(one.exists() && two.exists());

            // A tucked-away dock comes out when files touch the edge, and goes back when they leave.
            a.dock.refresh(&a.g, &[win(wb, "echo.exe")]).unwrap(); // its "window" opened, so the bounce ends
            a.dock.covered.set(true);
            pump(1500);
            assert!(!a.dock.busy());
            let bottom = POINTL { x: icon(0, 1).x, y: rects[0].bottom - 1 };
            at(&bottom);
            let mut e = all;
            dt.DragEnter(&data, keys, bottom, &mut e).unwrap();
            assert!(a.dock.near.get());
            pump(700);
            assert_eq!(over(icon(0, 1)), DROPEFFECT_COPY);
            let away = POINTL { x: bottom.x, y: rects[0].bottom - 300 };
            at(&away);
            dt.DragLeave().unwrap();
            pump(900);
            assert!(!a.dock.near.get() && !a.dock.busy());

            // The other screen's edge calls it over there.
            let other = POINTL { x: icon(1, 1).x, y: rects[1].bottom - 1 };
            at(&other);
            let mut e = all;
            edge.DragEnter(&data, keys, other, &mut e).unwrap();
            assert!(e == DROPEFFECT_NONE && a.dock_on.get() == 1);
            edge.DragLeave().unwrap();
            dt.DragEnter(&data, keys, other, &mut e).unwrap();
            pump(700);
            assert_eq!(over(icon(1, 1)), DROPEFFECT_COPY);
            dt.DragLeave().unwrap();
            println!("live_drop ok");
            std::process::exit(0); // releasing the COM objects in thread teardown can crash
        }
    }

    /// Opens a folder window on your desktop, checks the selection, and closes it: cargo test live_folder -- --ignored
    #[test]
    #[ignore]
    fn live_folder() {
        let (a, b) = (temp("a b & %PATH%.txt"), temp("--flag.txt"));
        open(&Opener::Folder, "", &[a.clone(), b.clone()]).unwrap();
        unsafe {
            let t = Instant::now();
            let h = loop {
                let found = sys::windows().into_iter().find(|w| w.key == "explorer.exe" && sys::text_of(w.hwnd).contains("desktop_custom_drop_test"));
                if let Some(w) = found { break w.hwnd; }
                assert!(t.elapsed().as_secs() < 10);
                std::thread::sleep(Duration::from_millis(100));
            };
            std::thread::sleep(Duration::from_millis(1500));
            let out = Command::new("powershell").args(["-NoProfile", "-Command", "(New-Object -Com Shell.Application).Windows() | ? { $_.LocationURL -like '*desktop_custom_drop_test*' } | % { $_.Document.SelectedItems() | % Name }"]).output().unwrap();
            let _ = PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0));
            println!("selected: {}", String::from_utf8_lossy(&out.stdout));
            assert!(a.exists() && b.exists());
        }
    }

    /// Needs Paint and Media Player installed and closed. Leaves them open on files of our own: cargo test live_store -- --ignored
    #[test]
    #[ignore]
    fn live_store() {
        let id = |app: &str| Opener::Store(app.into());
        let picture = temp("a b & %PATH%.bmp");
        let mut bmp = vec![b'B', b'M', 58, 0, 0, 0, 0, 0, 0, 0, 54, 0, 0, 0, 40, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 1, 0, 24, 0];
        bmp.resize(58, 0);
        std::fs::write(&picture, bmp).unwrap();
        println!("desktop app: {:?}", open(&id("Microsoft.Paint_8wekyb3d8bbwe!App"), "", &[picture]));
        let sound = temp("silent.wav");
        let mut wav = b"RIFF\x24\x40\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\x40\x1f\0\0\x01\0\x08\0data\0\x40\0\0".to_vec();
        wav.resize(44 + 0x4000, 128);
        std::fs::write(&sound, wav).unwrap();
        println!("UWP app: {:?}", open(&id("Microsoft.ZuneMusic_8wekyb3d8bbwe!Microsoft.ZuneMusic"), "", &[sound]));
    }
}
