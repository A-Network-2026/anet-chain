# Installs an ANET verifying node (follower) on Windows as a scheduled task:
# starts at boot without a signed-in user, runs as the low-privilege
# LOCAL SERVICE account, restarts 30 s after any exit, serves a read-only RPC
# on 127.0.0.1:9090. No database, no keys. A health check runs every 10 minutes.
#
#   powershell -ExecutionPolicy Bypass -File install-anet-node.ps1 -Binary .\anet-private-mainnet.exe
#
# Run from an elevated PowerShell. Remove with uninstall-anet-node.ps1.
param(
    [Parameter(Mandatory = $true)][string]$Binary,
    [string]$NodeHome = "$env:ProgramData\ANET\node",
    [string]$Peers = "https://explorer.a-network.net,https://anet-private-mainnet.onrender.com",
    [string]$RpcBind = "127.0.0.1:9090"
)
$ErrorActionPreference = "Stop"

foreach ($dir in "bin", "store", "logs") { New-Item -ItemType Directory -Force (Join-Path $NodeHome $dir) | Out-Null }
# Administrators and SYSTEM own the files; users may read; LOCAL SERVICE may write only the store and logs.
icacls $NodeHome /inheritance:r /grant:r "*S-1-5-32-544:(OI)(CI)F" "*S-1-5-18:(OI)(CI)F" "*S-1-5-32-545:(OI)(CI)RX" | Out-Null
foreach ($dir in "store", "logs") { icacls (Join-Path $NodeHome $dir) /grant "*S-1-5-19:(OI)(CI)M" | Out-Null }

Stop-ScheduledTask -TaskName "ANET Node" -ErrorAction SilentlyContinue
Get-Process anet-node -ErrorAction SilentlyContinue | Stop-Process -Force
# Stopping is asynchronous: wait for the old process to release the binary before replacing it.
Get-Process anet-node -ErrorAction SilentlyContinue | Wait-Process -Timeout 30 -ErrorAction SilentlyContinue
$copied = $false
for ($i = 0; $i -lt 15 -and -not $copied; $i++) {
    try { Copy-Item $Binary "$NodeHome\bin\anet-node.exe" -Force; $copied = $true } catch { Start-Sleep 1 }
}
if (-not $copied) {
    Start-ScheduledTask -TaskName "ANET Node" -ErrorAction SilentlyContinue
    throw "Could not replace anet-node.exe; the node was restarted on the previous binary."
}
Copy-Item (Join-Path $PSScriptRoot "node-health.ps1") "$NodeHome\bin\node-health.ps1" -Force
& "$NodeHome\bin\anet-node.exe" --version

# Task Scheduler discards console output, so a small loop writes the log and restarts the node.
@"
@echo off
set RUST_LOG=info
:run
"$NodeHome\bin\anet-node.exe" --follow-peer $Peers --expect-chain-id anet-private-mainnet-1 --follower-store "$NodeHome\store" --rpc-bind $RpcBind >> "$NodeHome\logs\node.log" 2>&1
ping -n 31 127.0.0.1 > nul
goto run
"@ | Set-Content "$NodeHome\bin\run-node.cmd" -Encoding ASCII

$settings = New-ScheduledTaskSettingsSet -ExecutionTimeLimit ([TimeSpan]::Zero) -StartWhenAvailable `
    -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -MultipleInstances IgnoreNew `
    -RestartCount 999 -RestartInterval (New-TimeSpan -Minutes 1)
Register-ScheduledTask -TaskName "ANET Node" -Force -Settings $settings `
    -Action (New-ScheduledTaskAction -Execute "cmd.exe" -Argument "/c `"$NodeHome\bin\run-node.cmd`"") `
    -Trigger (New-ScheduledTaskTrigger -AtStartup) `
    -Principal (New-ScheduledTaskPrincipal -UserId "NT AUTHORITY\LOCAL SERVICE" -LogonType ServiceAccount) | Out-Null

$healthArgs = "-NoProfile -ExecutionPolicy Bypass -File `"$NodeHome\bin\node-health.ps1`" -NodeHome `"$NodeHome`" -Rpc http://$RpcBind"
Register-ScheduledTask -TaskName "ANET Node Health" -Force `
    -Settings (New-ScheduledTaskSettingsSet -StartWhenAvailable -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries) `
    -Action (New-ScheduledTaskAction -Execute "powershell.exe" -Argument $healthArgs) `
    -Trigger (New-ScheduledTaskTrigger -Once -At (Get-Date).AddMinutes(5) -RepetitionInterval (New-TimeSpan -Minutes 10)) `
    -Principal (New-ScheduledTaskPrincipal -UserId "NT AUTHORITY\SYSTEM" -LogonType ServiceAccount) | Out-Null

Start-ScheduledTask -TaskName "ANET Node"
"Installed. Status: Invoke-RestMethod http://$RpcBind/health ; logs: $NodeHome\logs"
