[CmdletBinding()]
param([switch]$StartAtSignIn)
$ErrorActionPreference = 'Stop'
$root = Join-Path $env:LOCALAPPDATA 'Programs\AI Gateway'
$exe = Join-Path $root 'ai-gateway.exe'
if (Get-Process -Name ai-gateway -ErrorAction SilentlyContinue) {
    throw 'Exit AI Gateway from the tray first.'
}
Get-Command codex.exe -ErrorAction Stop | Out-Null
Push-Location $PSScriptRoot
try {
    cargo build --locked --release
    if ($LASTEXITCODE) { throw 'Build failed' }
    New-Item -ItemType Directory -Force -Path $root | Out-Null
    Copy-Item -LiteralPath 'target\release\ai-gateway.exe' -Destination $exe
    $link = (New-Object -ComObject WScript.Shell).CreateShortcut((Join-Path ([Environment]::GetFolderPath('Programs')) 'AI Gateway.lnk'))
    $link.TargetPath = $exe
    $link.WorkingDirectory = $root
    $link.Save()
    if ($StartAtSignIn) {
        Set-ItemProperty -LiteralPath 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run' -Name 'AI Gateway' -Value ('"' + $exe + '"')
    }
    Start-Process -FilePath $exe -WorkingDirectory $root -WindowStyle Hidden
} finally {
    Pop-Location
}
