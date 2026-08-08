# netwatch installer (Windows)
#
#   irm https://raw.githubusercontent.com/dylangroos/netwatch/main/install.ps1 | iex
#
# Installs to %LOCALAPPDATA%\netwatch and adds that directory to your user PATH.
# No admin rights required.

$ErrorActionPreference = 'Stop'

$repo  = 'dylangroos/netwatch'
$asset = 'netwatch-x86_64-pc-windows-msvc.exe'
$dir   = Join-Path $env:LOCALAPPDATA 'netwatch'
$dest  = Join-Path $dir 'netwatch.exe'
$url   = "https://github.com/$repo/releases/latest/download/$asset"

[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12

New-Item -ItemType Directory -Force -Path $dir | Out-Null

Write-Host "Downloading $asset ..."
try {
    Invoke-WebRequest -Uri $url -OutFile $dest -UseBasicParsing
} catch {
    Write-Host "Download failed. Is there a published release yet?" -ForegroundColor Red
    Write-Host "  https://github.com/$repo/releases"
    exit 1
}

Write-Host "Installed to $dest" -ForegroundColor Green

# Add to the *user* PATH only - never the machine PATH, which would need admin
# and affect everyone on the box.
$userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
if ($userPath -split ';' -notcontains $dir) {
    [Environment]::SetEnvironmentVariable('Path', "$userPath;$dir", 'User')
    Write-Host "Added $dir to your PATH - restart your terminal, then run: netwatch"
} else {
    Write-Host "Run: netwatch"
}
