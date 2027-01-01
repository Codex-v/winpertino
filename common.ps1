# Shared by apply.ps1 and undo.ps1.
$ErrorActionPreference = 'Stop'
$Backup = "$PSScriptRoot\backup\settings.json"
$Exe = "$PSScriptRoot\desktop_custom.exe"
$RunKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
$Metrics = 'HKCU:\Control Panel\Desktop\WindowMetrics'
$Themes = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize'
Add-Type @'
using System; using System.Runtime.InteropServices;
public static class Desk {
  [StructLayout(LayoutKind.Sequential)] struct ABD { public int cb; public IntPtr hwnd; public uint msg, edge; public int l, t, r, b; public IntPtr lParam; }
  [DllImport("shell32.dll")] static extern IntPtr SHAppBarMessage(uint m, ref ABD d);
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern IntPtr FindWindowEx(IntPtr p, IntPtr after, string cls, string name);
  [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll")] static extern bool ShowWindow(IntPtr h, int cmd);
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern IntPtr SendMessageTimeout(IntPtr h, uint m, IntPtr w, string l, uint f, uint ms, out IntPtr r);
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern bool SystemParametersInfo(uint a, uint p, string v, uint f);
  static IntPtr Tray() { return FindWindowEx(IntPtr.Zero, IntPtr.Zero, "Shell_TrayWnd", null); }
  public static void AutoHide(bool on) { var d = new ABD(); d.cb = Marshal.SizeOf(d); d.hwnd = Tray(); d.lParam = (IntPtr)(on ? 1 : 2); SHAppBarMessage(10, ref d); }
  public static void ShowTaskbar() { ShowWindow(Tray(), 8); IntPtr h = IntPtr.Zero; while ((h = FindWindowEx(IntPtr.Zero, h, "Shell_SecondaryTrayWnd", null)) != IntPtr.Zero) ShowWindow(h, 8); }
  public static void Wallpaper(string path) { if (!SystemParametersInfo(20, 0, path, 3)) throw new Exception("wallpaper not set"); }
  public static void Spacing(uint across, uint down) { SystemParametersInfo(13, across, null, 3); SystemParametersInfo(24, down, null, 3); }
  public static void ThemeChanged() { IntPtr r; SendMessageTimeout((IntPtr)0xffff, 0x1A, IntPtr.Zero, "ImmersiveColorSet", 2, 500, out r); }
  public static void Icons(bool show) {
    IntPtr view = FindWindowEx(FindWindowEx(IntPtr.Zero, IntPtr.Zero, "Progman", null), IntPtr.Zero, "SHELLDLL_DefView", null), w = IntPtr.Zero, r;
    while (view == IntPtr.Zero && (w = FindWindowEx(IntPtr.Zero, w, "WorkerW", null)) != IntPtr.Zero) view = FindWindowEx(w, IntPtr.Zero, "SHELLDLL_DefView", null);
    if (view == IntPtr.Zero) throw new Exception("desktop view not found");
    if (IsWindowVisible(FindWindowEx(view, IntPtr.Zero, "SysListView32", null)) != show) SendMessageTimeout(view, 0x111, (IntPtr)0x7402, null, 2, 2000, out r);
  }
}
'@
# Windows keeps a separate wallpaper for each virtual desktop.
$Desktops = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Explorer\VirtualDesktops\Desktops'
function Stop-Dock {
  if (Test-Path $Exe) { & $Exe --quit | Out-Null }
  for ($i = 0; $i -lt 50; $i++) { if (-not (Get-Process desktop_custom -ErrorAction SilentlyContinue)) { return }; Start-Sleep -Milliseconds 100 }
  Get-Process desktop_custom -ErrorAction SilentlyContinue | Stop-Process -Force
}
# What apply.ps1 is about to change, for undo.ps1 to put back.
function Save-Settings($to) {
  $m = Get-ItemProperty $Metrics
  $explorer = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Explorer'
  $s = [ordered]@{
    EnableTransparency = (Get-ItemProperty $Themes).EnableTransparency
    HideIcons = [int](Get-ItemProperty "$explorer\Advanced").HideIcons
    TaskbarAutoHide = (Get-ItemProperty "$explorer\StuckRects3").Settings[8] -band 1
    IconSpacing = $m.IconSpacing
    IconVerticalSpacing = $m.IconVerticalSpacing
  }
  New-Item -ItemType Directory -Force (Split-Path $to) | Out-Null
  $s | ConvertTo-Json | Set-Content $to -Encoding utf8
}
