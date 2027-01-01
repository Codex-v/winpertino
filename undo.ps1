# Restores the desktop exactly as it was before apply.ps1.
. "$PSScriptRoot\common.ps1"
$b = Get-Content $Backup -Raw | ConvertFrom-Json
Stop-Dock
[Desk]::ShowTaskbar()
[Desk]::AutoHide([bool]$b.TaskbarAutoHide)
[Desk]::Icons(-not $b.HideIcons)
if ($b.IconSpacing) { [Desk]::Spacing([int]$b.IconSpacing / -15, [int]$b.IconVerticalSpacing / -15) } # stored as -15 per pixel
Remove-ItemProperty $RunKey desktop_custom -ErrorAction SilentlyContinue
Set-ItemProperty $Themes EnableTransparency $b.EnableTransparency
[Desk]::ThemeChanged()
if ($b.WallPaper) { # only backups from when this changed the wallpaper
  Set-ItemProperty 'HKCU:\Control Panel\Desktop' WallpaperStyle $b.WallpaperStyle
  Set-ItemProperty 'HKCU:\Control Panel\Desktop' TileWallpaper $b.TileWallpaper
  $w = if ($b.WallPaper -and (Test-Path -LiteralPath $b.WallPaper)) { $b.WallPaper } else { $b.WallpaperCopy }
  [Desk]::Wallpaper([string]$w)
}
foreach ($d in $b.DesktopWallpapers) {
  if (-not (Test-Path "$Desktops\$($d.Id)")) { continue } # that desktop was closed since
  if ($null -eq $d.Wallpaper) { Remove-ItemProperty "$Desktops\$($d.Id)" Wallpaper -ErrorAction SilentlyContinue } else { Set-ItemProperty "$Desktops\$($d.Id)" Wallpaper $d.Wallpaper }
}
'Original desktop restored.'
