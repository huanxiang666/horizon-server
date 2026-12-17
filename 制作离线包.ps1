#requires -Version 5.1
[CmdletBinding()]
param(
    [Parameter(Mandatory=$true)][string]$Destination,
    [switch]$IncludeWorld,
    [switch]$IncludeServerJar
)
$ErrorActionPreference = 'Stop'
$root = $PSScriptRoot
foreach ($required in 'horizon-server.exe','horizon-client.exe','horizon-prepare.exe','resources\registries.json','geyser\Geyser-Standalone.jar','server.toml','开服配置.json') {
    if (-not (Test-Path (Join-Path $root $required))) { throw "当前目录还不是完整部署包，缺少：$required" }
}
if (-not (Get-ChildItem (Join-Path $root 'viaproxy') -Filter 'ViaProxy*.jar' -ErrorAction SilentlyContinue)) {
    throw '缺少 viaproxy/ViaProxy jar'
}

$dest = [System.IO.Path]::GetFullPath($Destination)
if ($dest -eq [System.IO.Path]::GetFullPath($root)) { throw 'Destination 不能是当前目录自身' }
New-Item -ItemType Directory -Force -Path $dest | Out-Null

# 复制程序、配置和资源；运行日志/PID/缓存不带过去。
$exclude = @('.run','logs','backups','runtime','survival','.horizon','.horizon-cache','.git','.local')
if (-not $IncludeServerJar) { $exclude += 'server-26.3.jar' }
Get-ChildItem $root -Force | Where-Object {
    $_.Name -notin $exclude -and
    $_.Name -notlike '*.log' -and $_.Name -notlike '*.before-unified.bak'
} | ForEach-Object {
    Copy-Item $_.FullName $dest -Recurse -Force
}
if ($IncludeWorld -and (Test-Path (Join-Path $root 'survival'))) {
    Copy-Item (Join-Path $root 'survival') $dest -Recurse -Force
}
# 准备缓存很大且不能跨版本复用；只带 prepare 需要的官方版本清单。
$manifest = Join-Path $root '.local\minecraft\26.3\manifest.json'
if (Test-Path $manifest) {
    $manifestDest = Join-Path $dest '.local\minecraft\26.3'
    New-Item -ItemType Directory -Force -Path $manifestDest | Out-Null
    Copy-Item $manifest $manifestDest -Force
}

# 把 JDK 变成真正的便携运行时，而不是依赖 C:\jdk25。
$java = Join-Path $root 'runtime\jdk'
if (-not (Test-Path (Join-Path $java 'bin\java.exe'))) {
    if (Test-Path 'C:\jdk25\jdk-25.0.5.1+2\bin\java.exe') { $java = 'C:\jdk25\jdk-25.0.5.1+2' }
}
if (-not (Test-Path (Join-Path $java 'bin\java.exe'))) { throw '找不到可打包的 JDK 25' }
New-Item -ItemType Directory -Force -Path (Join-Path $dest 'runtime') | Out-Null
Copy-Item $java (Join-Path $dest 'runtime\jdk') -Recurse -Force

$size = (Get-ChildItem $dest -Recurse -Force | Measure-Object Length -Sum).Sum
Write-Host "离线包已生成：$dest（约 $([math]::Round($size/1MB,0)) MB）" -ForegroundColor Green
Write-Host '整个目录用 U 盘复制到离线机器，运行 setup-server.ps1 -Offline，然后运行 启动服务器.ps1。'
Write-Host '注意：resources 和 server-26.3.jar 来自你自己的游戏，仅作私有部署，不要上传公开仓库。' -ForegroundColor Yellow
