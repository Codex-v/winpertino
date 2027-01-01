# Turns the macOS-style desktop on. Reversible with undo.ps1.
. "$PSScriptRoot\common.ps1"
if (-not (Test-Path $Backup)) { throw "No backup at $Backup, so undo would not work. Nothing was changed." }
$b = Get-Content $Backup -Raw | ConvertFrom-Json
if (-not $b.PSObject.Properties['IconSpacing']) { # saved once, before the first change
  $m = Get-ItemProperty $Metrics
  $b | Add-Member IconSpacing $m.IconSpacing
  $b | Add-Member IconVerticalSpacing $m.IconVerticalSpacing
  $b | ConvertTo-Json | Set-Content $Backup -Encoding utf8
}
if (-not $b.PSObject.Properties['DesktopWallpapers']) {
  $each = @(Get-ChildItem $Desktops -ErrorAction SilentlyContinue | ForEach-Object { $w = $_.GetValue('Wallpaper'); if ($w -eq "$PSScriptRoot\wallpaper.png") { $w = $b.WallPaper }; @{ Id = $_.PSChildName; Wallpaper = $w } })
  $b | Add-Member DesktopWallpapers $each
  $b | ConvertTo-Json -Depth 4 | Set-Content $Backup -Encoding utf8
}
Stop-Dock
$built = "$PSScriptRoot\target\release\desktop_custom.exe"
if (Test-Path $built) { Copy-Item $built $Exe -Force }
Set-ItemProperty $Themes EnableTransparency 1
[Desk]::ThemeChanged()
[Desk]::Icons($true)
[Desk]::Spacing(100, 90) # pixels between desktop icons
[Desk]::AutoHide($true)
Set-ItemProperty $RunKey desktop_custom "`"$Exe`""
Start-Process $Exe
'Desktop applied. Run undo.ps1 to go back.'
