# One health line for the ANET node on Windows, appended to logs\health.log.
# Restarts the node task to rotate node.log when it passes 50 MB.
param(
    [string]$NodeHome = "$env:ProgramData\ANET\node",
    [string]$Rpc = "http://127.0.0.1:9090",
    [string]$Peer = "https://explorer.a-network.net",
    [int]$MaxLag = 3
)
$ErrorActionPreference = "SilentlyContinue"
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12

$localHead = Invoke-RestMethod "$Rpc/sync/head" -TimeoutSec 10 -UseBasicParsing
$peerHead = Invoke-RestMethod "$Peer/sync/head" -TimeoutSec 20 -UseBasicParsing
$nodeStatus = Invoke-RestMethod "$Rpc/node/status" -TimeoutSec 10 -UseBasicParsing
$proc = Get-Process anet-node | Select-Object -First 1

$state = "OK"; $lag = "-"
if (-not $localHead) { $state = "DOWN" }
elseif ($peerHead) {
    $lag = $peerHead.block_count - $localHead.block_count
    if ($lag -gt $MaxLag) { $state = "LAGGING" }
}
else { $state = "PEER_UNREACHABLE" }

$inSync = @($nodeStatus.peers | Where-Object { $_.state -eq "in_sync" }).Count
$storeMb = [int]((Get-ChildItem "$NodeHome\store" -Recurse -File | Measure-Object Length -Sum).Sum / 1MB)
$freeGb = [int]((Get-Item $NodeHome).PSDrive.Free / 1GB)
if ($freeGb -lt 2) { $state = "$state,LOW_DISK" }
$rssMb = "-"; $cpuS = "-"
if ($proc) { $rssMb = [int]($proc.WorkingSet64 / 1MB); $cpuS = [int]$proc.CPU }

$line = "{0} status={1} local={2} peer={3} lag={4} peers_in_sync={5} rss_mb={6} cpu_s={7} store_mb={8} disk_free_gb={9}" -f `
    (Get-Date).ToUniversalTime().ToString("yyyy-MM-ddTHH:mm:ssZ"), $state, $localHead.block_count, $peerHead.block_count, `
    $lag, $inSync, $rssMb, $cpuS, $storeMb, $freeGb
$healthLog = "$NodeHome\logs\health.log"
if ((Test-Path $healthLog) -and (Get-Item $healthLog).Length -gt 5MB) { Move-Item $healthLog "$healthLog.1" -Force }
Add-Content $healthLog $line

$nodeLog = "$NodeHome\logs\node.log"
if ((Test-Path $nodeLog) -and (Get-Item $nodeLog).Length -gt 50MB) {
    Stop-ScheduledTask -TaskName "ANET Node"
    Get-Process anet-node | Stop-Process -Force
    Move-Item $nodeLog "$nodeLog.1" -Force
    Start-ScheduledTask -TaskName "ANET Node"
}
if ($state -ne "OK" -and $state -ne "PEER_UNREACHABLE") { exit 1 }
