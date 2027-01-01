# Winpertino

![The dock and top bar](screenshots/desktop.jpg)

[Watch the 10 second demo](screenshots/winpertino_demo.mp4)

A macOS-style dock and menu bar for Windows 11, in Rust. It replaces the taskbar without patching Explorer.

## Install

Needs Windows 11 and [Rust](https://rustup.rs) with the MSVC build tools.

```powershell
git clone https://github.com/Codex-v/winpertino
cd winpertino
cargo build --release
powershell -ExecutionPolicy Bypass -File apply.ps1
```

`apply.ps1` saves your settings to `backup\` first, then hides the taskbar, turns transparency on, widens the desktop icon spacing and starts the dock at login. `undo.ps1` puts it all back. The dock starts with File Explorer only: open an app, right-click its icon and choose Keep in Dock.

It uses a few undocumented Windows calls, so a Windows update can break parts of it. Developed and used on one Windows 11 PC so far.

## Use

| Do this | How |
|---|---|
| Turn it on | `powershell -ExecutionPolicy Bypass -File apply.ps1` |
| Go back to the old desktop | `powershell -ExecutionPolicy Bypass -File undo.ps1` |
| Change the dock's apps | Right-click an icon > Keep in Dock, Remove, Move Left or Move Right |
| Get the old taskbar back for a moment | Right-click the dock > Show Windows Taskbar |
| Rebuild after code changes | `cargo test && cargo build --release`, then `apply.ps1` |

**Dock:** one icon per app. Click opens it, or brings all its windows forward; click again to minimize it, or to pick from a list if it has several windows. Rest on an icon to see live previews you can click or close. Right-click lists the windows and lets you keep, remove or move the app in the dock. An icon that bounces with an orange dot wants your attention. Apps on other virtual desktops stay in the dock, and clicking one takes you there. Middle-click opens a new window. It slides away while a window is maximized or full screen; touch the bottom edge of the screen to bring it back.

**Keyboard:** Alt+Tab switches between apps, most recent first. Keep Alt down and use Tab, Shift+Tab, the arrows or the mouse; Q closes the app, H minimizes it, Esc cancels. Alt+` goes through the windows of the app in front. Win+Shift+D opens the dock as a menu. While an administrator window is in front, Alt+Tab is Windows' own.
**Animation:** windows fly into their dock icon when minimized and back out when restored, and a newly opened app grows out of its icon. It uses undocumented Windows calls; after two crashes the dock restarts without it.

**Files:** drop files on an icon to open them with that app, or rest there a moment to bring its windows forward and drop into them. On File Explorer's icon a drop shows the files in their folder; nothing is moved. Terminals don't accept drops.

**Several monitors:** each has its own top bar. Touch the bottom edge of a screen to bring the dock to it.

**App menus:** the top bar shows the front app's icon, name and menus. An app with an ordinary Windows menu (Notepad++, for example) has it moved out of its window; click the app's name > Keep Menu in Window to leave it there (saved in `menus_in_window.txt`). Other apps get menus that press their own shortcuts; the lists are at the top of `src/menu.rs`. Apps running as administrator keep their own menu. Every menu goes back into its window when the dock quits.

**Top bar:** the mark on the left opens Start, CPU opens Task Manager, volume opens Control Center (scroll to change it), the clock opens notifications. A globe with a warning appears only while there is no internet; click it for network settings.

**Control Center:** click a tile to turn Wi-Fi or Bluetooth on or off, right-click it for its settings page, and drag the sliders for volume and monitor brightness (shown if the monitor supports it). Windows has no app switch for the small tiles, so they open the matching settings page or Windows shortcut. Click elsewhere or press Esc to close.

**Tray icons:** they sit in the top bar and work as usual. Right-click the small arrow to choose which apps show; click it to peek at the hidden ones. Choices are saved in `tray_hidden.txt`.

`backup\` holds the original settings that `undo.ps1` restores. Don't delete it.

## Code

- `src/layout.rs`: magnification and bounce maths; icon size and spacing constants
- `src/dock.rs`, `src/bar.rs`: the two windows
- `src/menu.rs`: the front app's menus
- `src/preview.rs`, `src/tip.rs`: window previews and top bar labels
- `src/switcher.rs`: Alt+Tab, Alt+` and the keyboard menu
- `src/fx.rs`: window animation, on its own thread
- `src/drop.rs`: files dragged onto the dock
- `src/net.rs`: internet check
- `src/panel.rs`: Control Center
- `src/tray.rs`: tray icons
- `src/gfx.rs`: blur, icons and text
- `src/sys.rs`: Windows calls
- `src/main.rs`: message loop, and the supervisor that restores the taskbar after a crash
- `icons/`: top bar icons (18x18 SVG, built into the exe)
- `make_wallpaper.py`: regenerates `wallpaper.png`, which is no longer used

Built for monitors at 100% scale.

## License

Made by [Codex-v](https://github.com/Codex-v) (Ved Shah). You may use, change and share it for free as long as you credit Codex-v. You may not sell it or present it as your own work. No AI company or chatbot (ChatGPT, Claude, Gemini, Copilot and all others) may crawl it or use it to train AI. Full terms: [LICENSE](LICENSE).
