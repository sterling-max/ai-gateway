#Requires -RunAsAdministrator
[CmdletBinding()]
param([switch]$Disable)
$ErrorActionPreference = 'Stop'
$exe = Join-Path $env:LOCALAPPDATA 'Programs\AI Gateway\ai-gateway.exe'
$name = 'AIGateway-Private-8741'
if ($Disable) {
    Disable-NetFirewallRule -Name $name
    return
}
if (-not (Test-Path -LiteralPath $exe -PathType Leaf)) { throw 'Install AI Gateway first.' }
if (Get-NetFirewallRule -Name $name -ErrorAction SilentlyContinue) {
    Enable-NetFirewallRule -Name $name
} else {
    New-NetFirewallRule -Name $name -DisplayName 'AI Gateway (private subnet)' -Program $exe -Direction Inbound -Protocol TCP -LocalPort 8741 -RemoteAddress LocalSubnet -Profile Private -Action Allow -EdgeTraversalPolicy Block
}
