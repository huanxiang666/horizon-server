# ============================================================================
#  Horizon 双平台跨版本服务器 - 一键部署脚本
#  用法: 把 GitHub Actions 产物 (horizon-server-win-x64) 解压后，在本目录运行本脚本
#  前提: 本机有 Minecraft Java 版 26.3 安装(官方或第三方启动器均可) + 26.3 server.jar
# ============================================================================
param(
    [string]$MinecraftDir = "$env:APPDATA\.minecraft",
    [string]$ServerJar = "$PSScriptRoot\server-26.3.jar"
)
$ErrorActionPreference = 'Stop'
$root = $PSScriptRoot

# ---- 1) JDK 25 (TUNA 镜像，不走 GitHub) ----
$jdk = "C:\jdk25\jdk-25.0.5.1+2"
if (-not (Test-Path "$jdk\bin\java.exe")) {
    Write-Host "[1/5] 下载 JDK 25..." -ForegroundColor Cyan
    $t = "$env:TEMP\jdk25.zip"
    curl.exe -f -sS -L -C - --retry 5 -o $t "https://mirrors.tuna.tsinghua.edu.cn/Adoptium/25/jdk/x64/windows/OpenJDK25U-jdk_x64_windows_hotspot_25.0.5.1_2.zip"
    New-Item -ItemType Directory -Force -Path C:\jdk25 | Out-Null
    Expand-Archive $t -DestinationPath C:\jdk25 -Force
    Remove-Item $t -Force
} else { Write-Host "[1/5] JDK 25 已就绪" -ForegroundColor Green }
$java = "$jdk\bin\java.exe"

# ---- 2) Geyser 基岩版网关 ----
New-Item -ItemType Directory -Force -Path "$root\geyser" | Out-Null
if (-not (Test-Path "$root\geyser\Geyser-Standalone.jar")) {
    Write-Host "[2/5] 下载 Geyser..." -ForegroundColor Cyan
    curl.exe -f -sS -L -C - --retry 5 -o "$root\geyser\Geyser-Standalone.jar" "https://download.geysermc.org/v2/projects/geyser/versions/latest/builds/latest/downloads/standalone"
} else { Write-Host "[2/5] Geyser 已就绪" -ForegroundColor Green }

# ---- 3) ViaProxy 跨版本代理 (ghfast 镜像优先，官方兜底) ----
New-Item -ItemType Directory -Force -Path "$root\viaproxy" | Out-Null
if (-not (Test-Path "$root\viaproxy\ViaProxy.jar")) {
    Write-Host "[3/5] 下载 ViaProxy..." -ForegroundColor Cyan
    $url = "https://ghfast.top/https://github.com/ViaVersion/ViaProxy/releases/download/v3.5.0/ViaProxy-3.5.0.jar"
    curl.exe -f -sS -L -C - --retry 5 --max-time 300 -o "$root\viaproxy\ViaProxy.jar" $url
    if ($LASTEXITCODE -ne 0) {
        curl.exe -f -sS -L -C - --retry 5 --max-time 300 -o "$root\viaproxy\ViaProxy.jar" "https://github.com/ViaVersion/ViaProxy/releases/download/v3.5.0/ViaProxy-3.5.0.jar"
    }
} else { Write-Host "[3/5] ViaProxy 已就绪" -ForegroundColor Green }

# ---- 4) 服务器初始化 + 资源准备 ----
$env:JAVA_HOME = $jdk
$env:PATH = "$jdk\bin;$env:PATH"
if (-not (Test-Path "$root\server.toml")) {
    Write-Host "[4/5] 初始化服务器..." -ForegroundColor Cyan
    & "$root\horizon-server.exe" init --eula --world survival --seed 12345 --port 25565 --no-whitelist --offline --yes
    if ($LASTEXITCODE -ne 0) { throw "init 失败" }
}
if (-not (Test-Path "$root\resources\registries.json")) {
    if (-not (Test-Path $ServerJar)) {
        # 从 Mojang 公开 CDN 下载 26.3 server.jar
        Write-Host "       下载 26.3 server.jar (Mojang 公开 CDN)..." -ForegroundColor Cyan
        curl.exe -f -sS -L -C - --retry 5 -o $ServerJar "https://piston-data.mojang.com/v1/objects/33680f5f2ac32864d6d7cf5e56a705fdb3e05f4c/server.jar"
    }
    # 第三方启动器改写过的版本清单需要官方原版
    $m = "$root\.local\minecraft\26.3"
    if (-not (Test-Path "$m\manifest.json")) {
        New-Item -ItemType Directory -Force -Path $m | Out-Null
        curl.exe -f -sS -L -o "$m\manifest.json" "https://piston-meta.mojang.com/v1/packages/11f1aefe473eefba0af62e3286c33b692807b2eb/26.3.json"
    }
    Write-Host "       提取游戏数据 (horizon-prepare)..." -ForegroundColor Cyan
    & "$root\horizon-prepare.exe" --prepare --minecraft-dir=$MinecraftDir --server-jar=$ServerJar --output="$root\resources"
    if ($LASTEXITCODE -ne 0) { throw "资源准备失败: 请确认 -MinecraftDir 指向装有 26.3 的 .minecraft" }
} else { Write-Host "[4/5] 游戏资源已就绪" -ForegroundColor Green }

# ---- 5) Geyser 配置 + 一键启动脚本 ----
Write-Host "[5/5] 写配置..." -ForegroundColor Cyan
if (-not (Test-Path "$root\geyser\config.yml")) {
    Set-Content "$root\geyser\config.yml" @'
bedrock:
  address: 0.0.0.0
  port: 19132
  server-name: "Horizon Server"
  max-players: 20
remote:
  address: 127.0.0.1
  port: 25565
  auth-type: offline
'@
}
$ip = (Get-NetIPAddress -AddressFamily IPv4 | Where-Object { $_.IPAddress -notmatch '^(127|169\.254)' } | Select-Object -First 1).IPAddress
Set-Content "$root\启动服务器.ps1" @"
`$root = `"`$PSScriptRoot`"
`$java = "C:\jdk25\jdk-25.0.5.1+2\bin\java.exe"
Start-Process -FilePath "`$root\horizon-server.exe" -ArgumentList "run" -WorkingDirectory `$root
Start-Process -FilePath `$java -ArgumentList "-jar","`$root\geyser\Geyser-Standalone.jar" -WorkingDirectory "`$root\geyser"
Start-Process -FilePath `$java -ArgumentList "-cp","`$root\viaproxy\ViaProxy.jar","net.raphimc.viaproxy.ViaProxy","cli","--bind-address","0.0.0.0:25568","--backend-address","127.0.0.1:25565" -WorkingDirectory "`$root\viaproxy"
Write-Host "三件套已启动:"
Write-Host "  Java 26.3   -> ${ip}:25565"
Write-Host "  Java 跨版本 -> ${ip}:25568 (1.7.2~26.4)"
Write-Host "  基岩版      -> ${ip}:19132"
"@
Write-Host ""
Write-Host "=== 部署完成！运行 启动服务器.ps1 开服 ===" -ForegroundColor Yellow
Write-Host "  Java 26.3 客户端    -> ${ip}:25565"
Write-Host "  Java 老版本客户端   -> ${ip}:25568"
Write-Host "  基岩版客户端       -> ${ip}:19132"
