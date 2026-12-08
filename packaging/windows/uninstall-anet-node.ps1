# Stops and removes the ANET node scheduled tasks. Keeps the node folder
# (binary, verified store, logs); delete it yourself to remove everything.
param([string]$NodeHome = "$env:ProgramData\ANET\node")
foreach ($task in "ANET Node", "ANET Node Health") {
    Stop-ScheduledTask -TaskName $task -ErrorAction SilentlyContinue
    Unregister-ScheduledTask -TaskName $task -Confirm:$false -ErrorAction SilentlyContinue
}
Get-Process anet-node -ErrorAction SilentlyContinue | Stop-Process -Force
"Removed the ANET node tasks. The store and logs remain in $NodeHome."
