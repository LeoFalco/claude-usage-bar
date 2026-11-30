# Installs the latest Claude Usage Bar release for Windows and opens it. Later versions arrive
# through the app's own updater, which needs this installer (NSIS, per user, no admin).
# Usage: irm https://raw.githubusercontent.com/LeoFalco/claude-usage-bar/main/install.ps1 | iex
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'

$arch = if ($env:PROCESSOR_ARCHITECTURE -eq 'ARM64') { 'arm64' } else { 'x64' }
$url = "https://github.com/LeoFalco/claude-usage-bar/releases/latest/download/ClaudeUsageBar-windows-$arch-setup.exe"
$setup = Join-Path ([IO.Path]::GetTempPath()) "ClaudeUsageBar-setup-$([IO.Path]::GetRandomFileName()).exe"
try {
    Write-Host "Downloading $url"
    Invoke-WebRequest $url -OutFile $setup -UseBasicParsing
    # Downloaded files carry the Mark of the Web; the installer is not code-signed, so clear it to avoid SmartScreen.
    Unblock-File $setup
    Get-Process ClaudeUsageBar -ErrorAction SilentlyContinue | Stop-Process -Force
    Start-Process $setup -ArgumentList '/S' -Wait
} finally {
    Remove-Item -Force $setup -ErrorAction SilentlyContinue
}

# v1.0.0 shipped a bare exe here; the installer replaces it.
Remove-Item -Recurse -Force (Join-Path $env:LOCALAPPDATA 'Programs\ClaudeUsageBar') -ErrorAction SilentlyContinue

$entry = Get-ItemProperty 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\*' -ErrorAction SilentlyContinue |
    Where-Object DisplayName -eq 'Claude Usage Bar' | Select-Object -First 1
$dir = if ($entry.InstallLocation) { $entry.InstallLocation.Trim('"') } else { Join-Path $env:LOCALAPPDATA 'Claude Usage Bar' }
$exe = Join-Path $dir 'ClaudeUsageBar.exe'
if (Test-Path $exe) {
    Start-Process $exe
    Write-Host "Installed $exe. Look for the usage number in the system tray (it may be under the ^ overflow)."
} else {
    Write-Host "Installed. Open Claude Usage Bar from the Start menu."
}
