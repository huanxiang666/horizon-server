#requires -Version 5.1
[CmdletBinding()]
param(
    [string]$Root = $PSScriptRoot,
    [string]$ConfigPath = (Join-Path $PSScriptRoot '开服配置.json')
)
$ErrorActionPreference = 'Stop'

function Read-Config {
    if (-not (Test-Path $ConfigPath)) { throw "找不到配置文件：$ConfigPath" }
    $c = Get-Content $ConfigPath -Raw -Encoding UTF8 | ConvertFrom-Json
    foreach ($name in 'javaPort','bedrockPort') {
        $port = [int]$c.$name
        if ($port -lt 1 -or $port -gt 65535) { throw "$name 必须是 1~65535 的端口" }
    }
    $backendPort = [int]$c.javaPort + 1
    if ($backendPort -gt 65535) { throw 'javaPort 过大，无法分配内部后端端口（javaPort + 1）' }
    $ports = @([int]$c.javaPort, $backendPort, [int]$c.bedrockPort)
    if (($ports | Select-Object -Unique).Count -ne 3) { throw '统一入口、内部后端和基岩版端口不能相同' }
    if ([int]$c.viewDistance -lt 2 -or [int]$c.viewDistance -gt 32) { throw 'viewDistance 建议为 2~32' }
    if ([int]$c.simulationDistance -lt 2 -or [int]$c.simulationDistance -gt [int]$c.viewDistance) {
        throw 'simulationDistance 必须不小于 2，且不能大于 viewDistance'
    }
    return $c
}

function Quote-Toml([string]$s) { '"' + ($s -replace '\\','\\' -replace '"','\"') + '"' }

function Set-TomlValue([string]$Text, [string]$Section, [string]$Key, [string]$Value) {
    $pattern = "(?ms)(^\[$([regex]::Escape($Section))\]\s*\r?\n)(.*?)(?=^\[|\z)"
    return [regex]::Replace($Text, $pattern, {
        param($m)
        $body = $m.Groups[2].Value
        $kv = "(?m)^(\s*$([regex]::Escape($Key))\s*=\s*).*$"
        if ([regex]::IsMatch($body, $kv)) {
            $body = [regex]::Replace($body, $kv, ('${1}' + $Value))
        } else {
            $body = $body.TrimEnd() + "`r`n$key = $Value`r`n"
        }
        return $m.Groups[1].Value + $body
    })
}

function Set-YamlValue([string]$Text, [string]$Section, [string]$Key, [string]$Value) {
    $pattern = "(?ms)(^$([regex]::Escape($Section)):\s*\r?\n)(.*?)(?=^[A-Za-z]|\z)"
    return [regex]::Replace($Text, $pattern, {
        param($m)
        $body = $m.Groups[2].Value
        $kv = "(?m)^(\s{2}$([regex]::Escape($Key)):\s*).*$"
        if ([regex]::IsMatch($body, $kv)) {
            $body = [regex]::Replace($body, $kv, ('${1}' + $Value))
        } else {
            $body = $body.TrimEnd() + "`r`n  ${key}: $Value`r`n"
        }
        return $m.Groups[1].Value + $body
    })
}

function Set-YamlTopValue([string]$Text, [string]$Key, [string]$Value) {
    $kv = "(?m)^($([regex]::Escape($Key)):\s*).*$"
    if ([regex]::IsMatch($Text, $kv)) { return [regex]::Replace($Text, $kv, ('${1}' + $Value)) }
    return $Text.TrimEnd() + "`r`n${key}: $Value`r`n"
}

$c = Read-Config
$backendPort = [int]$c.javaPort + 1
$bind = '127.0.0.1'

$serverToml = Join-Path $Root 'server.toml'
if (-not (Test-Path $serverToml)) {
    & (Join-Path $Root 'horizon-server.exe') --dir $Root init --eula --world survival --port $c.javaPort --no-whitelist --offline --yes
    if ($LASTEXITCODE -ne 0) { throw 'horizon-server init 失败' }
}
$text = Get-Content $serverToml -Raw -Encoding UTF8
if (-not (Test-Path "$serverToml.before-unified.bak")) { Copy-Item $serverToml "$serverToml.before-unified.bak" }
$text = Set-TomlValue $text 'server' 'motd' (Quote-Toml $c.motd)
$text = Set-TomlValue $text 'server' 'port' ([string]$backendPort)
$text = Set-TomlValue $text 'server' 'bind' (Quote-Toml $bind)
$text = Set-TomlValue $text 'server' 'max_players' ([string][int]$c.maxPlayers)
$text = Set-TomlValue $text 'server' 'online_mode' ($(if ($c.onlineMode) {'true'} else {'false'}))
$text = Set-TomlValue $text 'server' 'view_distance' ([string][int]$c.viewDistance)
$text = Set-TomlValue $text 'server' 'simulation_distance' ([string][int]$c.simulationDistance)
$text = Set-TomlValue $text 'engine' 'low_memory' ($(if ($c.lowMemory) {'true'} else {'false'}))
$text = Set-TomlValue $text 'backups' 'keep' ([string][int]$c.backupKeep)
$text = Set-TomlValue $text 'properties' 'allow-flight' 'true'
Set-Content $serverToml $text -Encoding UTF8 -NoNewline

$geyserDir = Join-Path $Root 'geyser'
$geyserConfig = Join-Path $geyserDir 'config.yml'
if (Test-Path $geyserDir) {
    $floodgateKey = Join-Path $geyserDir 'key.pem'
    if (-not (Test-Path $floodgateKey)) {
        $keyBytes = [byte[]]::new(16)
        $rng = [System.Security.Cryptography.RandomNumberGenerator]::Create()
        try { $rng.GetBytes($keyBytes) } finally { $rng.Dispose() }
        [System.IO.File]::WriteAllBytes($floodgateKey, $keyBytes)
        Write-Host "已生成 Floodgate 共享密钥：$floodgateKey" -ForegroundColor Cyan
    }
}
if (Test-Path $geyserConfig) {
    $yaml = Get-Content $geyserConfig -Raw -Encoding UTF8
    if (-not (Test-Path "$geyserConfig.before-unified.bak")) { Copy-Item $geyserConfig "$geyserConfig.before-unified.bak" }
    $yamlBind = if ($c.ipv6) { '"[::]"' } else { '0.0.0.0' }
    $yaml = Set-YamlValue $yaml 'bedrock' 'address' $yamlBind
    $yaml = Set-YamlValue $yaml 'bedrock' 'port' ([string][int]$c.bedrockPort)
    $yaml = Set-YamlValue $yaml 'java' 'address' '127.0.0.1'
    $yaml = Set-YamlValue $yaml 'java' 'port' ([string]$backendPort)
    $yaml = Set-YamlValue $yaml 'java' 'auth-type' 'floodgate'
    $yaml = Set-YamlValue $yaml 'advanced' 'floodgate-key-file' 'key.pem'
    $yaml = Set-YamlValue $yaml 'motd' 'primary-motd' ('"' + ($c.motd -replace '"','\"') + '"')
    $yaml = Set-YamlValue $yaml 'motd' 'secondary-motd' ('"' + ($c.bedrockMotd -replace '"','\"') + '"')
    $yaml = Set-YamlValue $yaml 'motd' 'passthrough-motd' 'false'
    $yaml = Set-YamlValue $yaml 'motd' 'max-players' ([string][int]$c.maxPlayers)
    $yaml = Set-YamlValue $yaml 'gameplay' 'server-name' ('"' + ($c.serverName -replace '"','\"') + '"')
    $yaml = Set-YamlTopValue $yaml 'enable-metrics' 'false'
    $advanced = [regex]::Match($yaml, '(?ms)^advanced:\s*\r?\n.*')
    if ($advanced.Success -and $advanced.Value -notmatch '(?m)^\s+validate-bedrock-login:\s*true') {
        $yaml = [regex]::Replace($yaml, '(?m)^(\s+validate-bedrock-login:\s*).*$', '${1}true')
    }
    Set-Content $geyserConfig $yaml -Encoding UTF8 -NoNewline
}

$viaDir = Join-Path $Root 'viaproxy'
$viaConfig = Join-Path $viaDir 'viaproxy.yml'
if (Test-Path $viaDir) {
    $viaBind = if ($c.ipv6) { "'[::]:$($c.javaPort)'" } else { "0.0.0.0:$($c.javaPort)" }
    $viaMotd = "'" + ($c.motd -replace "'", "''") + "'"
    if (Test-Path $viaConfig) {
        $viaYaml = Get-Content $viaConfig -Raw -Encoding UTF8
        if (-not (Test-Path "$viaConfig.before-unified.bak")) { Copy-Item $viaConfig "$viaConfig.before-unified.bak" }
    } else {
        $viaYaml = @"
frontend:
  bind-address: $viaBind
  online-mode: false
  compression-threshold: 256
  motd:
    description: $viaMotd
proxy:
  chat-signing: true
  rewrite-handshake-packet: true
  rewrite-transfer-packets: true
backend:
  address: 127.0.0.1:$($c.javaPort)
  version: Auto Detect (1.7+ servers)
  auth-method: NONE
advanced:
  ignore-protocol-translation-errors: false
config-version: 2
"@
    }
    $viaYaml = [regex]::Replace($viaYaml, '(?m)^(\s{2}bind-address:\s*).*$', ('${1}' + $viaBind))
    $viaYaml = [regex]::Replace($viaYaml, '(?m)^(\s{2}address:\s*).*$', ('${1}' + "127.0.0.1:$backendPort"))
    $viaYaml = [regex]::Replace($viaYaml, '(?m)^(\s{4}description:\s*).*$', ('${1}' + $viaMotd))
    Set-Content $viaConfig $viaYaml -Encoding UTF8 -NoNewline
}

Write-Host '配置已应用：' -ForegroundColor Green
Write-Host "  Java 1.7.2~26.4 -> $($c.javaPort)（ViaProxy 统一入口）"
Write-Host "  Horizon 后端     -> 127.0.0.1:$backendPort"
Write-Host "  Bedrock          -> $($c.bedrockPort)"
Write-Host "  MOTD             -> $($c.motd)"
Write-Host "  低配档        -> 视距 $($c.viewDistance)，模拟 $($c.simulationDistance)，最多 $($c.maxPlayers) 人"
Write-Host "  IPv6          -> $($c.ipv6)"
Write-Host '重启三个服务后生效。'
