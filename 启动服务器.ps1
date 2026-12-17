#requires -Version 5.1
[CmdletBinding()]
param([switch]$NoApply)
$ErrorActionPreference = 'Stop'
$root = $PSScriptRoot
$configPath = Join-Path $root '开服配置.json'
if (-not $NoApply -and (Test-Path (Join-Path $root '应用配置.ps1'))) {
    & (Join-Path $root '应用配置.ps1') -Root $root -ConfigPath $configPath
}
$c = Get-Content $configPath -Raw -Encoding UTF8 | ConvertFrom-Json

$candidates = @(
    (Join-Path $root 'runtime\jdk\bin\java.exe'),
    'C:\jdk25\jdk-25.0.5.1+2\bin\java.exe'
)
$java = $candidates | Where-Object { Test-Path $_ } | Select-Object -First 1
if (-not $java) {
    $cmd = Get-Command java.exe -ErrorAction SilentlyContinue
    if ($cmd) { $java = $cmd.Source }
}
if (-not $java) { throw '未找到 Java 25。联网部署请运行 setup-server.ps1；离线包请保留 runtime/jdk。' }

$runDir = Join-Path $root '.run'
New-Item -ItemType Directory -Force -Path $runDir | Out-Null
$heap = [Math]::Max(256, [int]$c.javaHeapMb)
$bind = if ($c.ipv6) { '[::]' } else { '0.0.0.0' }

function Start-Managed($Name, $FilePath, $Arguments, $WorkingDirectory) {
    $pidFile = Join-Path $runDir "$Name.pid"
    if (Test-Path $pidFile) {
        $oldPid = [int](Get-Content $pidFile -Raw)
        if (Get-Process -Id $oldPid -ErrorAction SilentlyContinue) {
            Write-Host "$Name 已在运行 (PID $oldPid)，跳过" -ForegroundColor Yellow
            return
        }
    }
    $logDir = Join-Path $root 'logs'
    New-Item -ItemType Directory -Force -Path $logDir | Out-Null
    $p = Start-Process -FilePath $FilePath -ArgumentList $Arguments -WorkingDirectory $WorkingDirectory `
        -WindowStyle Hidden -RedirectStandardOutput (Join-Path $logDir "$Name.out.log") `
        -RedirectStandardError (Join-Path $logDir "$Name.err.log") -PassThru
    Set-Content $pidFile $p.Id -Encoding ascii
    Write-Host "$Name 已启动 (PID $($p.Id))" -ForegroundColor Green
}

$horizonExe = Join-Path $root 'horizon-server.exe'
$horizonStatus = (& $horizonExe --dir $root status 2>$null | Out-String)
if ($horizonStatus -match '^Running') {
    Write-Host 'Horizon 已在运行，跳过' -ForegroundColor Yellow
} else {
    & $horizonExe --dir $root start
    if ($LASTEXITCODE -ne 0) { throw 'Horizon 启动失败，请查看 logs/supervisor.log' }
    Write-Host 'Horizon 已启动（后台监管模式）' -ForegroundColor Green
}

$geyserJar = Join-Path $root 'geyser\Geyser-Standalone.jar'
$geyserArgs = @("-Xms64m", "-Xmx${heap}m", '-XX:+UseSerialGC', '-Djava.net.preferIPv4Stack=false', '-jar', ('"' + $geyserJar + '"'))
Start-Managed 'geyser' $java $geyserArgs (Join-Path $root 'geyser')

$viaJar = Get-ChildItem (Join-Path $root 'viaproxy') -Filter 'ViaProxy*.jar' | Select-Object -First 1
if (-not $viaJar) { throw 'viaproxy 目录里没有 ViaProxy jar' }
$viaConfig = Join-Path $root 'viaproxy\viaproxy.yml'
$viaArgs = @("-Xms64m", "-Xmx${heap}m", '-XX:+UseSerialGC', '-cp', ('"' + $viaJar.FullName + '"'), 'net.raphimc.viaproxy.ViaProxy',
    'config', ('"' + $viaConfig + '"'))
Start-Managed 'viaproxy' $java $viaArgs $viaJar.DirectoryName

$lan = Get-NetIPAddress -AddressFamily IPv4 | Where-Object { $_.IPAddress -notmatch '^(127|169\.254)' } | Select-Object -First 1 -ExpandProperty IPAddress
Write-Host ''
Write-Host '连接地址（本机测试请把 IP 换成 127.0.0.1）：' -ForegroundColor Cyan
Write-Host "  Java 26.3       ${lan}:$($c.javaPort)"
Write-Host "  Java 1.7.2~26.4 ${lan}:$($c.legacyJavaPort)"
Write-Host "  Bedrock        ${lan}:$($c.bedrockPort)"
if ($c.publicAddress) { Write-Host "  对外地址       $($c.publicAddress)" }
Write-Host '停止服务：运行 停止服务器.ps1'
