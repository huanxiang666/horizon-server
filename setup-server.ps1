#requires -Version 5.1
[CmdletBinding()]
param(
    [string]$MinecraftDir = "$env:APPDATA\.minecraft",
    [string]$ServerJar = "$PSScriptRoot\server-26.3.jar",
    [switch]$Offline
)
$ErrorActionPreference = 'Stop'
$root = $PSScriptRoot

function Need-File($Path, $Hint) {
    if (-not (Test-Path $Path)) { throw "$Hint`n缺少：$Path" }
}

# 1) 便携 JDK 25。离线模式绝不尝试下载。
$java = Join-Path $root 'runtime\jdk\bin\java.exe'
if (-not (Test-Path $java)) {
    if ($Offline) {
        $installed = 'C:\jdk25\jdk-25.0.5.1+2\bin\java.exe'
        if (Test-Path $installed) { $java = $installed }
    } else {
        Write-Host '[1/5] 下载便携 JDK 25（清华镜像）' -ForegroundColor Cyan
        $zip = Join-Path $env:TEMP 'horizon-jdk25.zip'
        curl.exe -f -sS -L -C - --retry 5 -o $zip 'https://mirrors.tuna.tsinghua.edu.cn/Adoptium/25/jdk/x64/windows/OpenJDK25U-jdk_x64_windows_hotspot_25.0.5.1_2.zip'
        if ($LASTEXITCODE -ne 0) { throw 'JDK 下载失败' }
        $tmp = Join-Path $root 'runtime\jdk-tmp'
        New-Item -ItemType Directory -Force -Path $tmp | Out-Null
        Expand-Archive $zip -DestinationPath $tmp -Force
        $jdkDir = Get-ChildItem $tmp -Directory | Select-Object -First 1
        New-Item -ItemType Directory -Force -Path (Join-Path $root 'runtime') | Out-Null
        Move-Item $jdkDir.FullName (Join-Path $root 'runtime\jdk')
        Remove-Item $tmp,$zip -Recurse -Force -ErrorAction SilentlyContinue
    }
}
Need-File $java '离线包需要 runtime/jdk，或先在有网机器运行联网安装。'
$env:JAVA_HOME = Split-Path (Split-Path $java -Parent) -Parent
$env:PATH = "$env:JAVA_HOME\bin;$env:PATH"

# 2) Geyser 基岩网关。
$geyserDir = Join-Path $root 'geyser'
New-Item -ItemType Directory -Force -Path $geyserDir | Out-Null
$geyserJar = Join-Path $geyserDir 'Geyser-Standalone.jar'
if (-not (Test-Path $geyserJar) -and -not $Offline) {
    Write-Host '[2/5] 下载 Geyser' -ForegroundColor Cyan
    curl.exe -f -sS -L -C - --retry 5 -o $geyserJar 'https://download.geysermc.org/v2/projects/geyser/versions/latest/builds/latest/downloads/standalone'
    if ($LASTEXITCODE -ne 0) { throw 'Geyser 下载失败' }
}
Need-File $geyserJar '离线包必须包含 geyser/Geyser-Standalone.jar。'

# 3) ViaProxy Java 跨版本网关。
$viaDir = Join-Path $root 'viaproxy'
New-Item -ItemType Directory -Force -Path $viaDir | Out-Null
$viaJar = Get-ChildItem $viaDir -Filter 'ViaProxy*.jar' -ErrorAction SilentlyContinue | Select-Object -First 1
if (-not $viaJar -and -not $Offline) {
    Write-Host '[3/5] 下载 ViaProxy' -ForegroundColor Cyan
    $target = Join-Path $viaDir 'ViaProxy.jar'
    curl.exe -f -sS -L -C - --retry 5 --max-time 300 -o $target 'https://ghfast.top/https://github.com/ViaVersion/ViaProxy/releases/download/v3.5.0/ViaProxy-3.5.0.jar'
    if ($LASTEXITCODE -ne 0) {
        curl.exe -f -sS -L -C - --retry 5 --max-time 300 -o $target 'https://github.com/ViaVersion/ViaProxy/releases/download/v3.5.0/ViaProxy-3.5.0.jar'
    }
    if ($LASTEXITCODE -ne 0) { throw 'ViaProxy 下载失败' }
    $viaJar = Get-Item $target
}
if (-not $viaJar) { throw '离线包必须包含 viaproxy/ViaProxy.jar。' }

# 4) 初始化与本地资源。resources 已存在时无需 Minecraft、server.jar 或网络。
if (-not (Test-Path (Join-Path $root 'server.toml'))) {
    Write-Host '[4/5] 初始化 server.toml' -ForegroundColor Cyan
    & (Join-Path $root 'horizon-server.exe') --dir $root init --eula --world survival --seed 12345 --port 25565 --no-whitelist --offline --yes
    if ($LASTEXITCODE -ne 0) { throw 'horizon-server init 失败' }
}
if (-not (Test-Path (Join-Path $root 'resources\registries.json'))) {
    Need-File $ServerJar '资源尚未准备。离线安装请提供自己的 server-26.3.jar，或从已部署目录复制 resources。'
    $manifestDir = Join-Path $root '.local\minecraft\26.3'
    $manifest = Join-Path $manifestDir 'manifest.json'
    if (-not (Test-Path $manifest)) {
        $candidate = Join-Path $MinecraftDir 'versions\26.3\26.3.json'
        if ((Test-Path $candidate) -and ((Get-FileHash $candidate -Algorithm SHA1).Hash.ToLower() -eq '11f1aefe473eefba0af62e3286c33b692807b2eb')) {
            New-Item -ItemType Directory -Force -Path $manifestDir | Out-Null
            Copy-Item $candidate $manifest
        } elseif (-not $Offline) {
            New-Item -ItemType Directory -Force -Path $manifestDir | Out-Null
            curl.exe -f -sS -L -o $manifest 'https://piston-meta.mojang.com/v1/packages/11f1aefe473eefba0af62e3286c33b692807b2eb/26.3.json'
            if ($LASTEXITCODE -ne 0) { throw '官方版本清单下载失败' }
        } else {
            throw "离线资源准备还缺官方 26.3 清单。请从已部署目录复制 .local/minecraft/26.3/manifest.json 到 $manifest"
        }
    }
    Write-Host '       本地提取游戏数据（不访问网络）' -ForegroundColor Cyan
    & (Join-Path $root 'horizon-prepare.exe') --prepare --minecraft-dir=$MinecraftDir --server-jar=$ServerJar --output="$root\resources"
    if ($LASTEXITCODE -ne 0) { throw "资源准备失败。请用 -MinecraftDir 指定含有 26.3 的 .minecraft，或复制已有 resources。" }
}

# 5) 首次生成最小配置，再由统一配置脚本写入 MOTD/端口/低配值。
$geyserConfig = Join-Path $geyserDir 'config.yml'
if (-not (Test-Path $geyserConfig)) {
    Set-Content $geyserConfig @'
bedrock:
  address: "[::]"
  port: 19132
  transport: nethernet
java:
  address: 127.0.0.1
  port: 25566
  auth-type: floodgate
motd:
  primary-motd: "Horizon Server"
  secondary-motd: "Bedrock + Java"
  passthrough-motd: false
gameplay:
  server-name: "Horizon Server"
advanced:
  bedrock:
    validate-bedrock-login: true
enable-metrics: false
'@ -Encoding UTF8
}
& (Join-Path $root '应用配置.ps1') -Root $root -ConfigPath (Join-Path $root '开服配置.json')

Write-Host ''
if ($Offline) {
    Write-Host '=== 离线部署检查完成，全程未发起下载 ===' -ForegroundColor Green
} else {
    Write-Host '=== 联网部署完成 ===' -ForegroundColor Green
}
Write-Host '运行 启动服务器.ps1 开服；改 MOTD/端口请编辑 开服配置.json。'
