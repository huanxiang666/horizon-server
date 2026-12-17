#requires -Version 5.1
$root = $PSScriptRoot
$horizon = Join-Path $root 'horizon-server.exe'
if (Test-Path $horizon) {
    & $horizon --dir $root stop
    Write-Host 'Horizon 已请求停止并保存世界。'
}
$runDir = Join-Path $root '.run'
foreach ($name in 'geyser','viaproxy') {
    $pidFile = Join-Path $runDir "$name.pid"
    if (Test-Path $pidFile) {
        $targetPid = [int](Get-Content $pidFile -Raw)
        $p = Get-Process -Id $targetPid -ErrorAction SilentlyContinue
        if ($p) { Stop-Process -Id $targetPid -Force; Write-Host "$name 已停止 (PID $targetPid)" }
        Remove-Item $pidFile -Force -ErrorAction SilentlyContinue
    }
}
$hpid = Join-Path $runDir 'horizon.pid'
if (Test-Path $hpid) { Remove-Item $hpid -Force -ErrorAction SilentlyContinue }
