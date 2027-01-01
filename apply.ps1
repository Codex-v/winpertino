# Turns the macOS-style desktop on. Reversible with undo.ps1.
. "$PSScriptRoot\common.ps1"
$built = "$PSScriptRoot\target\release\desktop_custom.exe"
if (-not (Test-Path $built) -and -not (Test-Path $Exe)) { throw 'Build it first: cargo build --release. Nothing was changed.' }
if (-not (Test-Path $Backup)) { Save-Settings $Backup } # once, before the first change
Stop-Dock
if (Test-Path $built) { Copy-Item $built $Exe -Force }
Set-ItemProperty $Themes EnableTransparency 1
[Desk]::ThemeChanged()
[Desk]::Icons($true)
[Desk]::Spacing(100, 90) # pixels between desktop icons
[Desk]::AutoHide($true)
Set-ItemProperty $RunKey desktop_custom "`"$Exe`""
Start-Process $Exe
'Desktop applied. Run undo.ps1 to go back.'
