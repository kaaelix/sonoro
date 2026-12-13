<# : batch
@echo off
title WuWa Emulator Launcher
set "LAUNCH_BAT_DIR=%~dp0"
set "LAUNCH_BAT_FILE=%~f0"
set "LAUNCH_BAT_ARGS=%*"
powershell -NoProfile -ExecutionPolicy Bypass -Command "$raw = [System.IO.File]::ReadAllText($env:LAUNCH_BAT_FILE, [System.Text.Encoding]::UTF8); $sep = '#' + '__PS__'; $parts = $raw -split [regex]::Escape($sep), 2; if ($parts.Length -lt 2) { exit 1 }; Invoke-Expression $parts[1]"
exit /b %errorlevel%
#>
#__PS__
$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"
try { [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12 -bor [Net.SecurityProtocolType]::Tls13 } catch { try { [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12 } catch {} }

$DefaultRemoteIp = "43.167.4.171"
$SingBoxFallbackVersion = "1.14.9"
$WintunVersion = "0.14.1"
$localAppBase = if (-not [string]::IsNullOrWhiteSpace($env:LOCALAPPDATA)) { $env:LOCALAPPDATA } elseif (-not [string]::IsNullOrWhiteSpace($env:USERPROFILE)) { Join-Path $env:USERPROFILE "AppData\Local" } else { [System.IO.Path]::GetTempPath() }
$StateDir = Join-Path $localAppBase "WuwaPrivateServer"
$ConfigFile = Join-Path $StateDir "config.json"
$SingBoxDir = Join-Path $StateDir "sing-box"

$script:AutoConnect = $false
$rawLaunchArgs = if ($null -ne $env:LAUNCH_BAT_ARGS) { $env:LAUNCH_BAT_ARGS.Trim() } else { "" }
if ($rawLaunchArgs -match '(?:^|\s)--auto-connect(?:\s+"([^"]+)"|\s+([^\s]+))?') {
    $script:AutoConnect = $true
    $passedCfg = if ($Matches[1]) { $Matches[1] } elseif ($Matches[2]) { $Matches[2] } else { "" }
    if (-not [string]::IsNullOrWhiteSpace($passedCfg) -and (Test-Path -LiteralPath $passedCfg)) {
        $ConfigFile = $passedCfg
        $StateDir = Split-Path -Path $ConfigFile -Parent
        $SingBoxDir = Join-Path $StateDir "sing-box"
    }
}

function Load-Config {
    if (Test-Path -LiteralPath $ConfigFile) {
        try {
            $obj = Get-Content -Raw -LiteralPath $ConfigFile | ConvertFrom-Json
            $vpnVal = if ($obj.PSObject.Properties["VpnLink"]) { [string]$obj.VpnLink } else { "" }
            return [PSCustomObject]@{
                GameExePath = [string]$obj.GameExePath
                PublicIp = if ([string]::IsNullOrWhiteSpace([string]$obj.PublicIp)) { $DefaultRemoteIp } else { [string]$obj.PublicIp }
                ServerRoot = [string]$obj.ServerRoot
                VpnLink = $vpnVal
            }
        } catch {}
    }
    return [PSCustomObject]@{ GameExePath = ""; PublicIp = $DefaultRemoteIp; ServerRoot = ""; VpnLink = "" }
}

function Save-Config {
    param([string]$ExePath, [string]$Ip, [string]$ServerRoot, [string]$VpnLink = "")
    $cfgDir = Split-Path -Path $ConfigFile -Parent
    if (-not (Test-Path -LiteralPath $cfgDir)) {
        New-Item -ItemType Directory -Path $cfgDir -Force | Out-Null
    }
    $json = ([PSCustomObject]@{ GameExePath = $ExePath; PublicIp = $Ip; ServerRoot = $ServerRoot; VpnLink = $VpnLink }) | ConvertTo-Json
    [System.IO.File]::WriteAllText($ConfigFile, $json, [System.Text.UTF8Encoding]::new($false))
}

function Test-IsAdmin {
    try {
        $id = [Security.Principal.WindowsIdentity]::GetCurrent()
        $pr = [Security.Principal.WindowsPrincipal]::new($id)
        return $pr.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
    } catch {
        return $false
    }
}

function Test-VpnLinkInput {
    param([string]$Text)
    if ([string]::IsNullOrWhiteSpace($Text)) { return $false }
    $t = $Text.Trim().Trim('"')
    if ($t -match '^(?i)(hy2|hysteria2|vless|vmess|trojan|ss|socks|socks5|socks4|socks4a|http|https)://') { return $true }
    if ($t.StartsWith("{")) { return $true }
    if ($t -match '\.json$' -and (Test-Path -LiteralPath $t)) { return $true }
    return $false
}

function Test-LoopbackTarget {
    param([string]$TargetHost)
    if ([string]::IsNullOrWhiteSpace($TargetHost)) { return $false }
    $h = $TargetHost.Trim().ToLowerInvariant()
    if ($h -eq "localhost" -or $h -eq "::1" -or $h -eq "0:0:0:0:0:0:0:1") { return $true }
    if ($h -match '^127\.') { return $true }
    return $false
}

function Decode-Base64Text {
    param([string]$Raw)
    if ([string]::IsNullOrWhiteSpace($Raw)) { return "" }
    $s = $Raw.Trim().Replace('-', '+').Replace('_', '/')
    $mod = $s.Length % 4
    if ($mod -eq 2) { $s += "==" }
    elseif ($mod -eq 3) { $s += "=" }
    elseif ($mod -eq 1) { throw "Invalid base64 length" }
    $bytes = [System.Convert]::FromBase64String($s)
    return [System.Text.Encoding]::UTF8.GetString($bytes)
}

function Parse-QueryStringMap {
    param([string]$Query)
    $map = @{}
    if ([string]::IsNullOrWhiteSpace($Query)) { return $map }
    $q = $Query.TrimStart('?')
    foreach ($pair in ($q -split '&')) {
        if ([string]::IsNullOrWhiteSpace($pair)) { continue }
        $idx = $pair.IndexOf('=')
        if ($idx -lt 0) {
            $k = [uri]::UnescapeDataString($pair.Replace('+', ' '))
            $map[$k.ToLowerInvariant()] = ""
        } else {
            $k = [uri]::UnescapeDataString($pair.Substring(0, $idx).Replace('+', ' '))
            $v = [uri]::UnescapeDataString($pair.Substring($idx + 1).Replace('+', ' '))
            $map[$k.ToLowerInvariant()] = $v
        }
    }
    return $map
}

function Split-HostPort {
    param([string]$AuthorityHostPort, [int]$DefaultPort)
    $hp = $AuthorityHostPort.Trim()
    if ($hp -match '^\[([^\]]+)\]:(\d+)$') {
        return @{ Host = $Matches[1]; Port = [int]$Matches[2] }
    }
    if ($hp -match '^\[([^\]]+)\]$') {
        return @{ Host = $Matches[1]; Port = $DefaultPort }
    }
    $lastColon = $hp.LastIndexOf(':')
    if ($lastColon -gt 0 -and $hp.Substring($lastColon + 1) -match '^\d+$') {
        return @{ Host = $hp.Substring(0, $lastColon); Port = [int]$hp.Substring($lastColon + 1) }
    }
    return @{ Host = $hp; Port = $DefaultPort }
}

function Split-ShareUri {
    param([string]$UriText, [int]$DefaultPort)
    $u = $UriText.Trim()
    $schemeIdx = $u.IndexOf("://")
    if ($schemeIdx -lt 1) { throw "Invalid VPN URI: $u" }
    $scheme = $u.Substring(0, $schemeIdx).ToLowerInvariant()
    $rest = $u.Substring($schemeIdx + 3)

    $tag = ""
    $fragIdx = $rest.IndexOf('#')
    if ($fragIdx -ge 0) {
        $tag = [uri]::UnescapeDataString($rest.Substring($fragIdx + 1))
        $rest = $rest.Substring(0, $fragIdx)
    }

    $queryRaw = ""
    $qIdx = $rest.IndexOf('?')
    if ($qIdx -ge 0) {
        $queryRaw = $rest.Substring($qIdx + 1)
        $rest = $rest.Substring(0, $qIdx)
    }

    $pathIdx = $rest.IndexOf('/')
    if ($pathIdx -ge 0) {
        $rest = $rest.Substring(0, $pathIdx)
    }

    $userInfo = ""
    $hostPortRaw = $rest
    $atIdx = $rest.LastIndexOf('@')
    if ($atIdx -ge 0) {
        $userInfo = $rest.Substring(0, $atIdx)
        $hostPortRaw = $rest.Substring($atIdx + 1)
    }

    $hp = Split-HostPort -AuthorityHostPort $hostPortRaw -DefaultPort $DefaultPort
    $qMap = Parse-QueryStringMap -Query $queryRaw
    return @{
        Scheme = $scheme
        UserInfo = $userInfo
        Host = $hp.Host
        Port = [int]$hp.Port
        Query = $qMap
        Tag = $tag
    }
}

function Test-QueryBoolTrue {
    param($Map, [string[]]$Keys)
    foreach ($k in $Keys) {
        if ($Map.ContainsKey($k)) {
            $val = ([string]$Map[$k]).Trim().ToLowerInvariant()
            if ($val -in @("1", "true", "yes", "on")) { return $true }
        }
    }
    return $false
}

function Build-TlsConfig {
    param([bool]$Enabled, [string]$ServerName, [bool]$Insecure, [string]$AlpnCsv, [string]$Fingerprint, [string]$RealityPubKey = "", [string]$RealityShortId = "")
    if (-not $Enabled) { return $null }
    $tls = [ordered]@{ enabled = $true }
    if (-not [string]::IsNullOrWhiteSpace($ServerName)) {
        $tls["server_name"] = $ServerName.Trim()
    }
    if ($Insecure) {
        $tls["insecure"] = $true
    }
    if (-not [string]::IsNullOrWhiteSpace($AlpnCsv)) {
        $alpnList = @($AlpnCsv -split ',' | ForEach-Object { $_.Trim() } | Where-Object { $_ -ne "" })
        if ($alpnList.Count -gt 0) {
            $tls["alpn"] = [string[]]$alpnList
        }
    }
    $fp = if ([string]::IsNullOrWhiteSpace($Fingerprint) -and -not [string]::IsNullOrWhiteSpace($RealityPubKey)) { "chrome" } else { $Fingerprint }
    if (-not [string]::IsNullOrWhiteSpace($fp)) {
        $tls["utls"] = [ordered]@{ enabled = $true; fingerprint = $fp.Trim() }
    }
    if (-not [string]::IsNullOrWhiteSpace($RealityPubKey)) {
        $rel = [ordered]@{ enabled = $true; public_key = $RealityPubKey.Trim() }
        if (-not [string]::IsNullOrWhiteSpace($RealityShortId)) {
            $rel["short_id"] = $RealityShortId.Trim()
        }
        $tls["reality"] = $rel
    }
    return $tls
}

function Build-TransportConfig {
    param([string]$NetType, [string]$HostHdr, [string]$PathVal, [string]$ServiceName)
    $t = if ([string]::IsNullOrWhiteSpace($NetType)) { "tcp" } else { $NetType.Trim().ToLowerInvariant() }
    if ($t -in @("tcp", "raw", "none", "")) { return $null }
    if ($t -eq "ws") {
        $ws = [ordered]@{ type = "ws" }
        if (-not [string]::IsNullOrWhiteSpace($PathVal)) { $ws["path"] = $PathVal }
        if (-not [string]::IsNullOrWhiteSpace($HostHdr)) { $ws["headers"] = [ordered]@{ Host = $HostHdr } }
        return $ws
    }
    if ($t -eq "grpc") {
        $gr = [ordered]@{ type = "grpc" }
        if (-not [string]::IsNullOrWhiteSpace($ServiceName)) { $gr["service_name"] = $ServiceName }
        elseif (-not [string]::IsNullOrWhiteSpace($PathVal)) { $gr["service_name"] = $PathVal.TrimStart('/') }
        return $gr
    }
    if ($t -eq "httpupgrade") {
        $hu = [ordered]@{ type = "httpupgrade" }
        if (-not [string]::IsNullOrWhiteSpace($HostHdr)) { $hu["host"] = $HostHdr }
        if (-not [string]::IsNullOrWhiteSpace($PathVal)) { $hu["path"] = $PathVal }
        return $hu
    }
    if ($t -in @("h2", "http")) {
        $ht = [ordered]@{ type = "http" }
        if (-not [string]::IsNullOrWhiteSpace($HostHdr)) {
            $hList = @($HostHdr -split ',' | ForEach-Object { $_.Trim() } | Where-Object { $_ -ne "" })
            if ($hList.Count -gt 0) { $ht["host"] = [string[]]$hList }
        }
        if (-not [string]::IsNullOrWhiteSpace($PathVal)) { $ht["path"] = $PathVal }
        return $ht
    }
    return $null
}

function Parse-MbpsInt {
    param([string]$Raw)
    if ($Raw -match '(\d+)') { return [int]$Matches[1] }
    return 0
}

function ConvertFrom-VpnLinkToSpec {
    param([string]$VpnInput)
    $raw = $VpnInput.Trim().Trim('"')
    if ([string]::IsNullOrWhiteSpace($raw)) { return $null }

    if ($raw.StartsWith("{") -or ($raw -match '\.json$' -and (Test-Path -LiteralPath $raw))) {
        $jsonText = if ($raw.StartsWith("{")) { $raw } else { Get-Content -Raw -LiteralPath $raw -Encoding UTF8 }
        $parsedJson = $jsonText | ConvertFrom-Json
        if ($parsedJson.PSObject.Properties["outbounds"] -and $parsedJson.PSObject.Properties["inbounds"]) {
            return [PSCustomObject]@{ Kind = "full_config"; JsonText = $jsonText; Tag = "custom-json"; Type = "sing-box-json"; Server = ""; Port = 0 }
        }
        if ($parsedJson.PSObject.Properties["outbounds"]) {
            foreach ($ob in $parsedJson.outbounds) {
                if ($ob.type -notin @("direct", "block", "dns", "selector", "urltest")) {
                    $ob.tag = "proxy"
                    return [PSCustomObject]@{ Kind = "outbound"; Outbound = $ob; Tag = [string]$ob.tag; Type = [string]$ob.type; Server = [string]$ob.server; Port = [int]$ob.server_port }
                }
            }
            throw "No proxy outbound found in JSON"
        }
        if ($parsedJson.PSObject.Properties["type"]) {
            $parsedJson | Add-Member -MemberType NoteProperty -Name "tag" -Value "proxy" -Force
            return [PSCustomObject]@{ Kind = "outbound"; Outbound = $parsedJson; Tag = "proxy"; Type = [string]$parsedJson.type; Server = [string]$parsedJson.server; Port = [int]$parsedJson.server_port }
        }
        throw "Unrecognized sing-box JSON"
    }

    if ($raw -match '^(?i)vmess://') {
        $payload = $raw.Substring(8)
        $frag = ""
        if ($payload -match '^([^#]+)#(.*)$') {
            $payload = $Matches[1]
            $frag = [uri]::UnescapeDataString($Matches[2])
        }
        if ($payload -notmatch '@') {
            $vm = (Decode-Base64Text $payload) | ConvertFrom-Json
            $srv = [string]$vm.add
            $prt = [int]$vm.port
            $sni = if (-not [string]::IsNullOrWhiteSpace([string]$vm.sni)) { [string]$vm.sni } elseif (-not [string]::IsNullOrWhiteSpace([string]$vm.host)) { [string]$vm.host } else { $srv }
            $ob = [ordered]@{
                type = "vmess"
                tag = "proxy"
                server = $srv
                server_port = $prt
                uuid = [string]$vm.id
                security = if ([string]::IsNullOrWhiteSpace([string]$vm.scy)) { "auto" } else { [string]$vm.scy }
                alter_id = if ($null -ne $vm.aid -and "$($vm.aid)" -match '^\d+$') { [int]$vm.aid } else { 0 }
                packet_encoding = "xudp"
            }
            $tlsEnabled = ([string]$vm.tls -match '^(?i)(tls|1|true)$')
            $tlsCfg = Build-TlsConfig -Enabled $tlsEnabled -ServerName $sni -Insecure ($vm.allowInsecure -eq 1 -or $vm.insecure -eq 1) -AlpnCsv ([string]$vm.alpn) -Fingerprint ([string]$vm.fp)
            if ($null -ne $tlsCfg) { $ob["tls"] = $tlsCfg }
            $trCfg = Build-TransportConfig -NetType ([string]$vm.net) -HostHdr ([string]$vm.host) -PathVal ([string]$vm.path) -ServiceName ([string]$vm.path)
            if ($null -ne $trCfg) { $ob["transport"] = $trCfg }
            $lbl = if (-not [string]::IsNullOrWhiteSpace([string]$vm.ps)) { [string]$vm.ps } elseif ($frag) { $frag } else { "${srv}:${prt}" }
            return [PSCustomObject]@{ Kind = "outbound"; Outbound = $ob; Tag = $lbl; Type = "vmess"; Server = $srv; Port = $prt }
        }
    }

    if ($raw -match '^(?i)ss://') {
        $ssBody = $raw.Substring(5)
        $ssTag = ""
        $fIdx = $ssBody.IndexOf('#')
        if ($fIdx -ge 0) { $ssTag = [uri]::UnescapeDataString($ssBody.Substring($fIdx + 1)); $ssBody = $ssBody.Substring(0, $fIdx) }
        $qIdx = $ssBody.IndexOf('?')
        if ($qIdx -ge 0) { $ssBody = $ssBody.Substring(0, $qIdx) }
        $method = ""; $pass = ""; $srv = ""; $prt = 8388
        if ($ssBody -match '^([^@]+)@(.+)$') {
            $userPart = $Matches[1]
            $hp = Split-HostPort -AuthorityHostPort $Matches[2] -DefaultPort 8388
            $srv = $hp.Host; $prt = $hp.Port
            $decodedUser = [uri]::UnescapeDataString($userPart)
            if ($decodedUser -notmatch ':') {
                $decodedUser = Decode-Base64Text $decodedUser
            }
            $cIdx = $decodedUser.IndexOf(':')
            if ($cIdx -lt 1) { throw "Invalid ss:// userinfo" }
            $method = $decodedUser.Substring(0, $cIdx)
            $pass = $decodedUser.Substring($cIdx + 1)
        } else {
            $decodedAll = Decode-Base64Text $ssBody
            if ($decodedAll -match '^([^:]+):(.+)@([^@]+)$') {
                $method = $Matches[1]; $pass = $Matches[2]
                $hp = Split-HostPort -AuthorityHostPort $Matches[3] -DefaultPort 8388
                $srv = $hp.Host; $prt = $hp.Port
            } else {
                throw "Invalid legacy ss:// URI"
            }
        }
        $ob = [ordered]@{ type = "shadowsocks"; tag = "proxy"; server = $srv; server_port = $prt; method = $method; password = $pass }
        $lbl = if ($ssTag) { $ssTag } else { "${srv}:${prt}" }
        return [PSCustomObject]@{ Kind = "outbound"; Outbound = $ob; Tag = $lbl; Type = "shadowsocks"; Server = $srv; Port = $prt }
    }

    $p = Split-ShareUri -UriText $raw -DefaultPort 443
    $q = $p.Query
    $lbl = if ($p.Tag) { $p.Tag } else { "$($p.Host):$($p.Port)" }

    if ($p.Scheme -in @("hy2", "hysteria2")) {
        $password = [uri]::UnescapeDataString($p.UserInfo)
        $sni = if ($q.ContainsKey("sni")) { $q["sni"] } elseif ($q.ContainsKey("peer")) { $q["peer"] } else { $p.Host }
        $insecure = Test-QueryBoolTrue -Map $q -Keys @("insecure", "allowinsecure")
        $ob = [ordered]@{
            type = "hysteria2"
            tag = "proxy"
            server = $p.Host
            server_port = $p.Port
            password = $password
        }
        $upRaw = if ($q.ContainsKey("up")) { $q["up"] } elseif ($q.ContainsKey("upmbps")) { $q["upmbps"] } else { "" }
        $dnRaw = if ($q.ContainsKey("down")) { $q["down"] } elseif ($q.ContainsKey("downmbps")) { $q["downmbps"] } else { "" }
        $upVal = Parse-MbpsInt $upRaw
        $dnVal = Parse-MbpsInt $dnRaw
        if ($upVal -gt 0) { $ob["up_mbps"] = $upVal }
        if ($dnVal -gt 0) { $ob["down_mbps"] = $dnVal }
        if ($q.ContainsKey("obfs") -and $q["obfs"] -and $q["obfs"] -ne "none") {
            $ob["obfs"] = [ordered]@{
                type = $q["obfs"]
                password = if ($q.ContainsKey("obfs-password")) { $q["obfs-password"] } else { "" }
            }
        }
        $alpnCsv = if ($q.ContainsKey("alpn")) { $q["alpn"] } else { "" }
        $tlsCfg = Build-TlsConfig -Enabled $true -ServerName $sni -Insecure $insecure -AlpnCsv $alpnCsv -Fingerprint ""
        if ($q.ContainsKey("pinsha256") -and -not [string]::IsNullOrWhiteSpace($q["pinsha256"])) {
            $tlsCfg["certificate_public_key_sha256"] = @($q["pinsha256"])
        }
        $ob["tls"] = $tlsCfg
        return [PSCustomObject]@{ Kind = "outbound"; Outbound = $ob; Tag = $lbl; Type = "hysteria2"; Server = $p.Host; Port = $p.Port }
    }

    if ($p.Scheme -eq "vless") {
        $uuid = [uri]::UnescapeDataString($p.UserInfo)
        $sec = if ($q.ContainsKey("security")) { $q["security"].ToLowerInvariant() } else { "none" }
        $sni = if ($q.ContainsKey("sni")) { $q["sni"] } elseif ($q.ContainsKey("host")) { $q["host"] } else { $p.Host }
        $insecure = Test-QueryBoolTrue -Map $q -Keys @("insecure", "allowinsecure")
        $fp = if ($q.ContainsKey("fp")) { $q["fp"] } else { "" }
        $alpnCsv = if ($q.ContainsKey("alpn")) { $q["alpn"] } else { "" }
        $pbk = if ($q.ContainsKey("pbk")) { $q["pbk"] } else { "" }
        $sid = if ($q.ContainsKey("sid")) { $q["sid"] } else { "" }
        $netType = if ($q.ContainsKey("type")) { $q["type"] } else { "tcp" }
        $ob = [ordered]@{
            type = "vless"
            tag = "proxy"
            server = $p.Host
            server_port = $p.Port
            uuid = $uuid
            packet_encoding = "xudp"
        }
        if ($q.ContainsKey("flow") -and -not [string]::IsNullOrWhiteSpace($q["flow"])) {
            $ob["flow"] = $q["flow"]
        }
        $tlsCfg = Build-TlsConfig -Enabled ($sec -in @("tls", "reality")) -ServerName $sni -Insecure $insecure -AlpnCsv $alpnCsv -Fingerprint $fp -RealityPubKey $pbk -RealityShortId $sid
        if ($null -ne $tlsCfg) { $ob["tls"] = $tlsCfg }
        $trCfg = Build-TransportConfig -NetType $netType -HostHdr $(if ($q.ContainsKey("host")) { $q["host"] } else { "" }) -PathVal $(if ($q.ContainsKey("path")) { $q["path"] } else { "" }) -ServiceName $(if ($q.ContainsKey("servicename")) { $q["servicename"] } else { "" })
        if ($null -ne $trCfg) { $ob["transport"] = $trCfg }
        return [PSCustomObject]@{ Kind = "outbound"; Outbound = $ob; Tag = $lbl; Type = "vless"; Server = $p.Host; Port = $p.Port }
    }

    if ($p.Scheme -eq "vmess") {
        $uuid = [uri]::UnescapeDataString($p.UserInfo)
        $sec = if ($q.ContainsKey("security")) { $q["security"].ToLowerInvariant() } else { "none" }
        $sni = if ($q.ContainsKey("sni")) { $q["sni"] } elseif ($q.ContainsKey("host")) { $q["host"] } else { $p.Host }
        $insecure = Test-QueryBoolTrue -Map $q -Keys @("insecure", "allowinsecure")
        $netType = if ($q.ContainsKey("type")) { $q["type"] } else { "tcp" }
        $ob = [ordered]@{
            type = "vmess"
            tag = "proxy"
            server = $p.Host
            server_port = $p.Port
            uuid = $uuid
            security = if ($q.ContainsKey("encryption") -and $q["encryption"]) { $q["encryption"] } else { "auto" }
            alter_id = 0
            packet_encoding = "xudp"
        }
        $tlsCfg = Build-TlsConfig -Enabled ($sec -eq "tls") -ServerName $sni -Insecure $insecure -AlpnCsv $(if ($q.ContainsKey("alpn")) { $q["alpn"] } else { "" }) -Fingerprint $(if ($q.ContainsKey("fp")) { $q["fp"] } else { "" })
        if ($null -ne $tlsCfg) { $ob["tls"] = $tlsCfg }
        $trCfg = Build-TransportConfig -NetType $netType -HostHdr $(if ($q.ContainsKey("host")) { $q["host"] } else { "" }) -PathVal $(if ($q.ContainsKey("path")) { $q["path"] } else { "" }) -ServiceName $(if ($q.ContainsKey("servicename")) { $q["servicename"] } else { "" })
        if ($null -ne $trCfg) { $ob["transport"] = $trCfg }
        return [PSCustomObject]@{ Kind = "outbound"; Outbound = $ob; Tag = $lbl; Type = "vmess"; Server = $p.Host; Port = $p.Port }
    }

    if ($p.Scheme -eq "trojan") {
        $password = [uri]::UnescapeDataString($p.UserInfo)
        $sec = if ($q.ContainsKey("security")) { $q["security"].ToLowerInvariant() } else { "tls" }
        $sni = if ($q.ContainsKey("sni")) { $q["sni"] } elseif ($q.ContainsKey("peer")) { $q["peer"] } elseif ($q.ContainsKey("host")) { $q["host"] } else { $p.Host }
        $insecure = Test-QueryBoolTrue -Map $q -Keys @("insecure", "allowinsecure")
        $netType = if ($q.ContainsKey("type")) { $q["type"] } else { "tcp" }
        $ob = [ordered]@{ type = "trojan"; tag = "proxy"; server = $p.Host; server_port = $p.Port; password = $password }
        $tlsCfg = Build-TlsConfig -Enabled ($sec -ne "none") -ServerName $sni -Insecure $insecure -AlpnCsv $(if ($q.ContainsKey("alpn")) { $q["alpn"] } else { "" }) -Fingerprint $(if ($q.ContainsKey("fp")) { $q["fp"] } else { "" }) -RealityPubKey $(if ($q.ContainsKey("pbk")) { $q["pbk"] } else { "" }) -RealityShortId $(if ($q.ContainsKey("sid")) { $q["sid"] } else { "" })
        if ($null -ne $tlsCfg) { $ob["tls"] = $tlsCfg }
        $trCfg = Build-TransportConfig -NetType $netType -HostHdr $(if ($q.ContainsKey("host")) { $q["host"] } else { "" }) -PathVal $(if ($q.ContainsKey("path")) { $q["path"] } else { "" }) -ServiceName $(if ($q.ContainsKey("servicename")) { $q["servicename"] } else { "" })
        if ($null -ne $trCfg) { $ob["transport"] = $trCfg }
        return [PSCustomObject]@{ Kind = "outbound"; Outbound = $ob; Tag = $lbl; Type = "trojan"; Server = $p.Host; Port = $p.Port }
    }

    if ($p.Scheme -in @("socks", "socks5", "socks4", "socks4a")) {
        $port = if ($raw -match ':\d+') { $p.Port } else { 1080 }
        $ver = if ($p.Scheme -eq "socks4") { "4" } elseif ($p.Scheme -eq "socks4a") { "4a" } else { "5" }
        $ob = [ordered]@{ type = "socks"; tag = "proxy"; server = $p.Host; server_port = $port; version = $ver }
        if (-not [string]::IsNullOrWhiteSpace($p.UserInfo)) {
            $ui = [uri]::UnescapeDataString($p.UserInfo)
            if ($ui -notmatch ':') {
                try { $ui = Decode-Base64Text $ui } catch {}
            }
            $cIdx = $ui.IndexOf(':')
            if ($cIdx -ge 0) {
                $ob["username"] = $ui.Substring(0, $cIdx)
                $ob["password"] = $ui.Substring($cIdx + 1)
            } else {
                $ob["username"] = $ui
            }
        }
        return [PSCustomObject]@{ Kind = "outbound"; Outbound = $ob; Tag = $lbl; Type = "socks"; Server = $p.Host; Port = $port }
    }

    if ($p.Scheme -in @("http", "https")) {
        $defPort = if ($p.Scheme -eq "https") { 443 } else { 8080 }
        $port = if ($raw -match ':\d+') { $p.Port } else { $defPort }
        $ob = [ordered]@{ type = "http"; tag = "proxy"; server = $p.Host; server_port = $port }
        if (-not [string]::IsNullOrWhiteSpace($p.UserInfo)) {
            $ui = [uri]::UnescapeDataString($p.UserInfo)
            $cIdx = $ui.IndexOf(':')
            if ($cIdx -ge 0) {
                $ob["username"] = $ui.Substring(0, $cIdx)
                $ob["password"] = $ui.Substring($cIdx + 1)
            } else {
                $ob["username"] = $ui
            }
        }
        if ($p.Scheme -eq "https") {
            $sni = if ($q.ContainsKey("sni")) { $q["sni"] } else { $p.Host }
            $ob["tls"] = Build-TlsConfig -Enabled $true -ServerName $sni -Insecure (Test-QueryBoolTrue -Map $q -Keys @("insecure", "allowinsecure")) -AlpnCsv "" -Fingerprint ""
        }
        return [PSCustomObject]@{ Kind = "outbound"; Outbound = $ob; Tag = $lbl; Type = "http"; Server = $p.Host; Port = $port }
    }

    throw "Unsupported VPN scheme: $($p.Scheme)"
}

function Get-SingBoxArch {
    $arch = [string]$env:PROCESSOR_ARCHITECTURE
    if ($arch -match 'ARM64') { return @{ Sb = "windows-arm64"; Wintun = "arm64" } }
    if ($arch -eq 'x86' -and [string]::IsNullOrWhiteSpace($env:PROCESSOR_ARCHITEW6432)) { return @{ Sb = "windows-386"; Wintun = "x86" } }
    return @{ Sb = "windows-amd64"; Wintun = "amd64" }
}

function Download-ArchiveUrl {
    param([string]$Url, [string]$OutFile)
    $curlExe = Get-Command curl.exe -ErrorAction SilentlyContinue
    if ($curlExe) {
        & $curlExe.Source -fL --progress-bar -o $OutFile $Url
        if ($LASTEXITCODE -eq 0 -and (Test-Path -LiteralPath $OutFile) -and (Get-Item -LiteralPath $OutFile).Length -gt 0) {
            return
        }
    }
    Invoke-WebRequest -Uri $Url -OutFile $OutFile -TimeoutSec 60 -UseBasicParsing
}

function Ensure-SingBox {
    param([bool]$NeedTun = $true)
    if (-not (Test-Path -LiteralPath $SingBoxDir)) {
        New-Item -ItemType Directory -Path $SingBoxDir -Force | Out-Null
    }
    $archInfo = Get-SingBoxArch
    $sbExe = Join-Path $SingBoxDir "sing-box.exe"
    $wintunDll = Join-Path $SingBoxDir "wintun.dll"

    if (-not (Test-Path -LiteralPath $sbExe)) {
        $ver = $SingBoxFallbackVersion
        try {
            $curlExe = Get-Command curl.exe -ErrorAction SilentlyContinue
            if ($curlExe) {
                $hdr = (& $curlExe.Source -sI --connect-timeout 5 "https://github.com/SagerNet/sing-box/releases/latest" 2>$null) -join "`n"
                if ($hdr -match '(?im)^location:\s*https://github\.com/SagerNet/sing-box/releases/tag/v([^\s\r\n]+)') {
                    $ver = $Matches[1].Trim()
                }
            }
        } catch {}

        $zipName = "sing-box-$ver-$($archInfo.Sb).zip"
        $zipUrl = "https://github.com/SagerNet/sing-box/releases/download/v$ver/$zipName"
        $zipPath = Join-Path $SingBoxDir "sing-box.zip"
        $extractDir = Join-Path $SingBoxDir "_sb_extract"
        Write-Host "Downloading sing-box v$ver ($($archInfo.Sb))..."
        Remove-Item -LiteralPath $zipPath -Force -ErrorAction SilentlyContinue
        Remove-Item -LiteralPath $extractDir -Recurse -Force -ErrorAction SilentlyContinue
        try {
            Download-ArchiveUrl -Url $zipUrl -OutFile $zipPath
        } catch {
            if ($ver -ne $SingBoxFallbackVersion) {
                $ver = $SingBoxFallbackVersion
                $zipUrl = "https://github.com/SagerNet/sing-box/releases/download/v$ver/sing-box-$ver-$($archInfo.Sb).zip"
                Download-ArchiveUrl -Url $zipUrl -OutFile $zipPath
            } else {
                throw
            }
        }
        Expand-Archive -LiteralPath $zipPath -DestinationPath $extractDir -Force
        $foundExe = Get-ChildItem -Path $extractDir -Filter "sing-box.exe" -Recurse | Select-Object -First 1
        if ($null -eq $foundExe) { throw "sing-box.exe not found inside archive" }
        Move-Item -LiteralPath $foundExe.FullName -Destination $sbExe -Force
        Remove-Item -LiteralPath $zipPath -Force -ErrorAction SilentlyContinue
        Remove-Item -LiteralPath $extractDir -Recurse -Force -ErrorAction SilentlyContinue
        Write-Host "sing-box ready: $sbExe"
    }

    if ($NeedTun -and -not (Test-Path -LiteralPath $wintunDll)) {
        $wtUrl = "https://www.wintun.net/builds/wintun-$WintunVersion.zip"
        $wtZip = Join-Path $SingBoxDir "wintun.zip"
        $wtExtract = Join-Path $SingBoxDir "_wt_extract"
        Write-Host "Downloading wintun.dll v$WintunVersion..."
        Remove-Item -LiteralPath $wtZip -Force -ErrorAction SilentlyContinue
        Remove-Item -LiteralPath $wtExtract -Recurse -Force -ErrorAction SilentlyContinue
        Download-ArchiveUrl -Url $wtUrl -OutFile $wtZip
        Expand-Archive -LiteralPath $wtZip -DestinationPath $wtExtract -Force
        $candDll = Join-Path $wtExtract "wintun\bin\$($archInfo.Wintun)\wintun.dll"
        if (-not (Test-Path -LiteralPath $candDll)) {
            $candDll = (Get-ChildItem -Path $wtExtract -Filter "wintun.dll" -Recurse | Where-Object { $_.FullName -match $archInfo.Wintun } | Select-Object -First 1).FullName
        }
        if (-not $candDll -or -not (Test-Path -LiteralPath $candDll)) { throw "wintun.dll not found inside archive" }
        Move-Item -LiteralPath $candDll -Destination $wintunDll -Force
        Remove-Item -LiteralPath $wtZip -Force -ErrorAction SilentlyContinue
        Remove-Item -LiteralPath $wtExtract -Recurse -Force -ErrorAction SilentlyContinue
        Write-Host "wintun.dll ready: $wintunDll"
    }
    return $sbExe
}

function New-SingBoxConfig {
    param([string]$VpnLink, [string]$TargetHost, [string]$ConfigOutPath)
    $spec = ConvertFrom-VpnLinkToSpec -VpnInput $VpnLink
    if ($null -eq $spec) { throw "Empty VPN config" }
    if ($spec.Kind -eq "full_config") {
        [System.IO.File]::WriteAllText($ConfigOutPath, $spec.JsonText, [System.Text.UTF8Encoding]::new($false))
        return @{ Spec = $spec; Mode = "custom" }
    }

    $isLoopback = Test-LoopbackTarget -TargetHost $TargetHost
    $logFile = Join-Path $SingBoxDir "sing-box.log"

    if ($isLoopback) {
        $inbounds = [object[]]@(
            [ordered]@{ type = "direct"; tag = "fwd-5500"; listen = "127.0.0.1"; listen_port = 5500; network = "tcp"; override_address = "127.0.0.1"; override_port = 5500 },
            [ordered]@{ type = "direct"; tag = "fwd-8080"; listen = "127.0.0.1"; listen_port = 8080; network = "tcp"; override_address = "127.0.0.1"; override_port = 8080 },
            [ordered]@{ type = "direct"; tag = "fwd-1080"; listen = "127.0.0.1"; listen_port = 1080; override_address = "127.0.0.1"; override_port = 1080 },
            [ordered]@{ type = "direct"; tag = "fwd-13100"; listen = "127.0.0.1"; listen_port = 13100; override_address = "127.0.0.1"; override_port = 13100 }
        )
        $cfgObj = [ordered]@{
            log = [ordered]@{ level = "info"; timestamp = $true; output = $logFile }
            dns = [ordered]@{
                servers = [object[]]@(
                    [ordered]@{ type = "local"; tag = "dns-local" }
                )
                strategy = "ipv4_only"
                final = "dns-local"
            }
            inbounds = $inbounds
            outbounds = [object[]]@(
                $spec.Outbound,
                [ordered]@{ type = "direct"; tag = "direct" }
            )
            route = [ordered]@{
                default_domain_resolver = "dns-local"
                auto_detect_interface = $true
                rules = [object[]]@(
                    [ordered]@{ inbound = [object[]]@("fwd-5500", "fwd-8080", "fwd-1080", "fwd-13100"); outbound = "proxy" }
                )
                final = "direct"
            }
        }
        $json = $cfgObj | ConvertTo-Json -Depth 12
        [System.IO.File]::WriteAllText($ConfigOutPath, $json, [System.Text.UTF8Encoding]::new($false))
        return @{ Spec = $spec; Mode = "loopback_forward" }
    }

    $rules = [System.Collections.Generic.List[object]]::new()
    $rules.Add([ordered]@{ protocol = "dns"; action = "hijack-dns" })
    $rules.Add([ordered]@{ action = "sniff" })
    if (-not [string]::IsNullOrWhiteSpace($TargetHost)) {
        $parsedIp = $null
        if ([System.Net.IPAddress]::TryParse($TargetHost.Trim(), [ref]$parsedIp)) {
            $suffix = if ($parsedIp.AddressFamily -eq [System.Net.Sockets.AddressFamily]::InterNetworkV6) { "/128" } else { "/32" }
            $rules.Add([ordered]@{ ip_cidr = [object[]]@("$($parsedIp.IPAddressToString)$suffix"); outbound = "proxy" })
        } else {
            $rules.Add([ordered]@{ domain = [object[]]@($TargetHost.Trim()); outbound = "proxy" })
        }
    }
    $rules.Add([ordered]@{ ip_is_private = $true; outbound = "direct" })

    $cfgObj = [ordered]@{
        log = [ordered]@{ level = "info"; timestamp = $true; output = $logFile }
        dns = [ordered]@{
            servers = [object[]]@(
                [ordered]@{ type = "udp"; tag = "dns-remote"; server = "1.1.1.1"; detour = "proxy" },
                [ordered]@{ type = "local"; tag = "dns-local" }
            )
            rules = [object[]]@()
            strategy = "ipv4_only"
            final = "dns-remote"
        }
        inbounds = [object[]]@(
            [ordered]@{
                type = "tun"
                tag = "tun-in"
                interface_name = "WuwaVPN"
                address = [object[]]@("172.19.0.1/30")
                auto_route = $true
                strict_route = $false
                stack = "gvisor"
            },
            [ordered]@{
                type = "mixed"
                tag = "mixed-in"
                listen = "127.0.0.1"
                listen_port = 20808
            }
        )
        outbounds = [object[]]@(
            $spec.Outbound,
            [ordered]@{ type = "direct"; tag = "direct" }
        )
        route = [ordered]@{
            default_domain_resolver = "dns-local"
            auto_detect_interface = $true
            rules = [object[]]$rules.ToArray()
            final = "proxy"
        }
    }
    $json = $cfgObj | ConvertTo-Json -Depth 12
    [System.IO.File]::WriteAllText($ConfigOutPath, $json, [System.Text.UTF8Encoding]::new($false))
    return @{ Spec = $spec; Mode = "tun" }
}

function Stop-StaleSingBox {
    $sbExe = Join-Path $SingBoxDir "sing-box.exe"
    try {
        foreach ($p in (Get-Process -Name "sing-box" -ErrorAction SilentlyContinue)) {
            try {
                if ($p.Path -ieq $sbExe) {
                    Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue
                }
            } catch {}
        }
    } catch {}
}

function Start-SingBox {
    param([string]$VpnLink, [string]$TargetHost)
    Stop-StaleSingBox
    $isLoopback = Test-LoopbackTarget -TargetHost $TargetHost
    $sbExe = Ensure-SingBox -NeedTun (-not $isLoopback)
    $sbCfgPath = Join-Path $SingBoxDir "config.json"
    $sbLog = Join-Path $SingBoxDir "sing-box.log"
    $sbOut = Join-Path $SingBoxDir "sing-box.out.log"
    $sbErr = Join-Path $SingBoxDir "sing-box.err.log"
    Remove-Item -LiteralPath $sbLog -Force -ErrorAction SilentlyContinue

    $meta = New-SingBoxConfig -VpnLink $VpnLink -TargetHost $TargetHost -ConfigOutPath $sbCfgPath
    Write-Host "sing-box VPN [$($meta.Mode)]: $($meta.Spec.Type) ($($meta.Spec.Tag))"

    $chkOut = & $sbExe check -c $sbCfgPath 2>&1
    if ($LASTEXITCODE -ne 0) {
        throw "sing-box config invalid: $($chkOut -join ' ')"
    }

    $proc = Start-Process -FilePath $sbExe -ArgumentList "run", "-c", $sbCfgPath -WorkingDirectory $SingBoxDir -RedirectStandardOutput $sbOut -RedirectStandardError $sbErr -WindowStyle Hidden -PassThru

    $deadline = (Get-Date).AddSeconds(6)
    $ready = $false
    while ((Get-Date) -lt $deadline) {
        if ($proc.HasExited) { break }
        if ($meta.Mode -eq "loopback_forward") {
            $tc = [System.Net.Sockets.TcpClient]::new()
            try {
                $iar = $tc.BeginConnect("127.0.0.1", 5500, $null, $null)
                if ($iar.AsyncWaitHandle.WaitOne(250, $false)) {
                    $tc.EndConnect($iar)
                    $ready = $true
                    break
                }
            } catch {} finally { $tc.Dispose() }
        } elseif ($meta.Mode -eq "tun") {
            if ((Test-Path -LiteralPath $sbLog) -and ((Get-Content -Raw -LiteralPath $sbLog -ErrorAction SilentlyContinue) -match 'sing-box started')) {
                $ready = $true
                break
            }
        } else {
            $ready = $true
            break
        }
        Start-Sleep -Milliseconds 300
    }

    if ($proc.HasExited) {
        $errMsg = ""
        foreach ($lf in @($sbLog, $sbErr, $sbOut)) {
            if (Test-Path -LiteralPath $lf) {
                $txt = Get-Content -Raw -LiteralPath $lf -ErrorAction SilentlyContinue
                if (-not [string]::IsNullOrWhiteSpace($txt)) { $errMsg = $txt.Trim(); break }
            }
        }
        throw "sing-box exited unexpectedly ($($proc.ExitCode)): $errMsg"
    }
    if (-not $ready) { Start-Sleep -Milliseconds 1200 }
    Write-Host "sing-box running (PID $($proc.Id))."
    return $proc
}

function Stop-SingBox {
    param([System.Diagnostics.Process]$Proc)
    if ($null -eq $Proc) { return }
    try {
        if (-not $Proc.HasExited) {
            Write-Host "Stopping sing-box..."
            Stop-Process -Id $Proc.Id -Force -ErrorAction SilentlyContinue
        }
    } catch {}
}

function Test-ServerAlive {
    param([string]$Ip)
    Write-Host "Checking $Ip..."
    foreach ($port in @(8080, 5500)) {
        $client = [System.Net.Sockets.TcpClient]::new()
        try {
            $iar = $client.BeginConnect($Ip, $port, $null, $null)
            if (-not $iar.AsyncWaitHandle.WaitOne(3000, $false)) {
                Write-Host "Timeout: ${Ip}:${port}"
                return $false
            }
            $client.EndConnect($iar)
        } catch {
            Write-Host "Unreachable: ${Ip}:${port}"
            return $false
        } finally {
            $client.Dispose()
        }
    }

    try {
        $health = Invoke-WebRequest -Uri "http://${Ip}:5500/health" -TimeoutSec 3 -UseBasicParsing
        if ($health.StatusCode -ne 200) {
            Write-Host "Health check failed ($($health.StatusCode)): ${Ip}:5500"
            return $false
        }
    } catch {
        Write-Host "Health check unreachable: ${Ip}:5500"
        return $false
    }

    try {
        $logicResp = Invoke-WebRequest -Uri "http://${Ip}:5500/aki-logic/status" -TimeoutSec 3 -UseBasicParsing
        $logicJson = $logicResp.Content | ConvertFrom-Json
        if ($logicJson.online -eq $false) {
            Write-Host "Game server offline on $Ip"
            return $false
        }
    } catch {
        Write-Host "Game server unreachable on $Ip"
        return $false
    }

    Write-Host "Server online: $Ip"
    return $true
}

function Resolve-ExePath {
    param([string]$BaseDir)
    if ([string]::IsNullOrWhiteSpace($BaseDir)) { return $null }
    $clean = $BaseDir.Trim().Trim('"')
    if ($clean -match 'Client-Win64-Shipping\.exe$' -and (Test-Path -LiteralPath $clean)) { return $clean }
    foreach ($sub in @(
        "Client\Binaries\Win64\Client-Win64-Shipping.exe",
        "Wuthering Waves Game\Client\Binaries\Win64\Client-Win64-Shipping.exe",
        "Wuthering Waves\Wuthering Waves Game\Client\Binaries\Win64\Client-Win64-Shipping.exe"
    )) {
        $p = Join-Path $clean $sub
        if (Test-Path -LiteralPath $p) { return $p }
    }
    return $null
}

function Find-GameExe {
    param([string]$SavedExe)
    if (-not [string]::IsNullOrWhiteSpace($SavedExe) -and (Test-Path -LiteralPath $SavedExe)) { return $SavedExe }

    if (-not [string]::IsNullOrWhiteSpace($env:APPDATA)) {
        $krDir = Join-Path $env:APPDATA "KRLauncher"
        if (Test-Path -LiteralPath $krDir) {
            foreach ($f in (Get-ChildItem -Path $krDir -Filter "*.json" -Recurse -ErrorAction SilentlyContinue)) {
                try {
                    $txt = Get-Content -Raw -LiteralPath $f.FullName
                    foreach ($m in [regex]::Matches($txt, '[A-Za-z]:[/\\]{1,2}[^"\r\n<>|?*]+')) {
                        $hit = Resolve-ExePath ($m.Value -replace '\\\\', '\' -replace '/', '\')
                        if ($hit) { return $hit }
                    }
                } catch {}
            }
        }
    }

    if (Test-Path -LiteralPath "HKCU:\") {
        foreach ($rr in @(
            "HKCU:\Software\Kuro*",
            "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\*",
            "HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\*",
            "HKLM:\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\*"
        )) {
            foreach ($item in (Get-ItemProperty -Path $rr -ErrorAction SilentlyContinue)) {
                if ($item.DisplayName -match "Wuthering|MingChao" -or $item.PSChildName -match "KRLauncher|Wuthering") {
                    foreach ($prop in @($item.InstallLocation, $item.InstallPath, $item.UninstallString)) {
                        $hit = Resolve-ExePath ($prop -replace ',0$', '')
                        if ($hit) { return $hit }
                    }
                }
            }
        }

        $steam = (Get-ItemProperty -Path "HKCU:\Software\Valve\Steam" -ErrorAction SilentlyContinue).SteamPath
        if (-not $steam) { $steam = (Get-ItemProperty -Path "HKLM:\SOFTWARE\WOW6432Node\Valve\Steam" -ErrorAction SilentlyContinue).InstallPath }
        if ($steam) {
            $libs = @($steam)
            $vdf = Join-Path $steam "steamapps\libraryfolders.vdf"
            if (Test-Path -LiteralPath $vdf) {
                $vdfText = Get-Content -Raw -LiteralPath $vdf -ErrorAction SilentlyContinue
                foreach ($m in [regex]::Matches($vdfText, '"path"\s+"([^"]+)"')) {
                    $libs += ($m.Groups[1].Value -replace '\\\\', '\')
                }
            }
            foreach ($lib in $libs) {
                $hit = Resolve-ExePath (Join-Path $lib "steamapps\common\Wuthering Waves")
                if ($hit) { return $hit }
            }
        }
    }

    if (-not [string]::IsNullOrWhiteSpace($env:ProgramData)) {
        $epicDir = Join-Path $env:ProgramData "Epic\EpicGamesLauncher\Data\Manifests"
        if (Test-Path -LiteralPath $epicDir) {
            foreach ($f in (Get-ChildItem -Path $epicDir -Filter "*.item" -ErrorAction SilentlyContinue)) {
                try {
                    $item = Get-Content -Raw -LiteralPath $f.FullName | ConvertFrom-Json
                    if ($item.DisplayName -match "Wuthering" -or $item.InstallLocation -match "Wuthering") {
                        $hit = Resolve-ExePath $item.InstallLocation
                        if ($hit) { return $hit }
                    }
                } catch {}
            }
        }
    }

    $drives = Get-PSDrive -PSProvider FileSystem | Where-Object { $_.Root -match '^[A-Za-z]:\\$' }
    foreach ($d in $drives) {
        $root = $d.Root
        foreach ($sub in @(
            "Wuthering Waves", "Wuthering Waves Game", "Games\Wuthering Waves", "Games\Wuthering Waves Game",
            "Program Files\Wuthering Waves", "Program Files (x86)\Wuthering Waves",
            "Program Files\Epic Games\WutheringWaves", "Program Files (x86)\Steam\steamapps\common\Wuthering Waves"
        )) {
            $hit = Resolve-ExePath (Join-Path $root $sub)
            if ($hit) { return $hit }
        }
        foreach ($dir in (Get-ChildItem -Path $root -Directory -ErrorAction SilentlyContinue)) {
            $hit = Resolve-ExePath $dir.FullName
            if ($hit) { return $hit }
        }
    }
    return $null
}

function Set-IniKey {
    param([System.Collections.Generic.List[string]]$Lines, [string]$Section, [string]$Key, [string]$Value)
    $header = "[$Section]"
    $secIdx = -1
    for ($i = 0; $i -lt $Lines.Count; $i++) {
        if ($Lines[$i].Trim() -ieq $header) { $secIdx = $i; break }
    }
    if ($secIdx -lt 0) {
        if ($Lines.Count -gt 0 -and $Lines[$Lines.Count - 1].Trim() -ne "") { $Lines.Add("") }
        $Lines.Add($header)
        $Lines.Add("$Key=$Value")
        Write-Host "[$Section] $Key=$Value (added)"
        return $true
    }
    $endIdx = $Lines.Count
    for ($i = $secIdx + 1; $i -lt $Lines.Count; $i++) {
        $t = $Lines[$i].Trim()
        if ($t.StartsWith("[") -and $t.EndsWith("]")) { $endIdx = $i; break }
        if ($t -match ("^" + [regex]::Escape($Key) + "\s*=\s*(.*)$")) {
            $cur = $Matches[1].Trim()
            if ($cur -ieq $Value) {
                Write-Host "[$Section] $Key=$cur (ok)"
                return $false
            }
            $Lines[$i] = "$Key=$Value"
            Write-Host "[$Section] $Key=$cur -> $Value"
            return $true
        }
    }
    $insertIdx = $endIdx
    while ($insertIdx -gt ($secIdx + 1) -and [string]::IsNullOrWhiteSpace($Lines[$insertIdx - 1])) {
        $insertIdx--
    }
    $Lines.Insert($insertIdx, "$Key=$Value")
    Write-Host "[$Section] $Key=$Value (added)"
    return $true
}

function Patch-EngineIni {
    param([string]$IniPath)
    $dir = Split-Path -Path $IniPath -Parent
    if (-not (Test-Path -LiteralPath $dir)) { New-Item -ItemType Directory -Path $dir -Force | Out-Null }

    $lines = [System.Collections.Generic.List[string]]::new()
    if (Test-Path -LiteralPath $IniPath) {
        Write-Host "Engine.ini: $IniPath"
        foreach ($ln in (Get-Content -LiteralPath $IniPath -Encoding UTF8)) { $lines.Add($ln) }
    } else {
        Write-Host "Engine.ini (new): $IniPath"
    }

    $c1 = Set-IniKey -Lines $lines -Section "/Script/Engine.NetworkSettings" -Key "bVerifyPeer" -Value "False"
    $c2 = Set-IniKey -Lines $lines -Section "/Script/Engine.NetworkSettings" -Key "n.VerifyPeer" -Value "False"
    $c3 = Set-IniKey -Lines $lines -Section "HTTP" -Key "bVerifyPeer" -Value "False"

    if ($c1 -or $c2 -or $c3 -or -not (Test-Path -LiteralPath $IniPath)) {
        if ((Test-Path -LiteralPath $IniPath) -and -not (Test-Path -LiteralPath "$IniPath.bak")) {
            Copy-Item -LiteralPath $IniPath -Destination "$IniPath.bak" -Force
        }
        [System.IO.File]::WriteAllLines($IniPath, $lines, [System.Text.UTF8Encoding]::new($false))
    }
}

function Refresh-ProcessPath {
    $machinePath = [Environment]::GetEnvironmentVariable("Path", "Machine")
    $userPath = [Environment]::GetEnvironmentVariable("Path", "User")
    $cargoBin = Join-Path $env:USERPROFILE ".cargo\bin"
    $env:Path = "$cargoBin;$userPath;$machinePath;$env:Path"
}

function Find-ServerRoot {
    param([string]$SavedRoot)
    $candidates = [System.Collections.Generic.List[string]]::new()
    if (-not [string]::IsNullOrWhiteSpace($env:LAUNCH_BAT_DIR)) {
        $batDir = $env:LAUNCH_BAT_DIR.TrimEnd('\', '/')
        $candidates.Add($batDir)
        $parent = Split-Path -Path $batDir -Parent
        if (-not [string]::IsNullOrWhiteSpace($parent)) { $candidates.Add($parent) }
    }
    $candidates.Add($SavedRoot)
    $candidates.Add((Get-Location).Path)
    foreach ($c in $candidates) {
        if (-not [string]::IsNullOrWhiteSpace($c) -and (Test-Path -LiteralPath (Join-Path $c "Cargo.toml"))) {
            return $c
        }
    }
    return $null
}

function Find-ServerManagerScript {
    param([string]$ServerRoot)
    foreach ($p in @(
        (Join-Path $ServerRoot "proxy\server_manager.py"),
        (Join-Path $ServerRoot "server_manager.py"),
        (Join-Path (Split-Path -Path $ServerRoot -Parent) "proxy\server_manager.py")
    )) {
        if (Test-Path -LiteralPath $p) { return $p }
    }
    return $null
}

function Find-MsvcEnvScript {
    $pf86 = ${env:ProgramFiles(x86)}
    if (-not [string]::IsNullOrWhiteSpace($pf86)) {
        $vswhere = Join-Path $pf86 "Microsoft Visual Studio\Installer\vswhere.exe"
        if (Test-Path -LiteralPath $vswhere) {
            $installPath = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath 2>$null
            if (-not [string]::IsNullOrWhiteSpace($installPath)) {
                $devCmd = Join-Path $installPath.Trim() "Common7\Tools\VsDevCmd.bat"
                if (Test-Path -LiteralPath $devCmd) { return $devCmd }
                $vcVars = Join-Path $installPath.Trim() "VC\Auxiliary\Build\vcvars64.bat"
                if (Test-Path -LiteralPath $vcVars) { return $vcVars }
            }
        }
    }
    foreach ($p in @(
        "${env:ProgramFiles(x86)}\Microsoft Visual Studio\2022\BuildTools\VC\Auxiliary\Build\vcvars64.bat",
        "${env:ProgramFiles}\Microsoft Visual Studio\2022\Community\VC\Auxiliary\Build\vcvars64.bat",
        "${env:ProgramFiles(x86)}\Microsoft Visual Studio\2019\BuildTools\VC\Auxiliary\Build\vcvars64.bat"
    )) {
        if (-not [string]::IsNullOrWhiteSpace($p) -and (Test-Path -LiteralPath $p)) { return $p }
    }
    return $null
}

function Ensure-Compiler {
    if ((Get-Command cl.exe -ErrorAction SilentlyContinue) -or (Find-MsvcEnvScript) -or (Get-Command gcc.exe -ErrorAction SilentlyContinue)) {
        return
    }
    Write-Host "Downloading MSVC Build Tools..."
    $installer = Join-Path $env:TEMP "vs_BuildTools.exe"
    Invoke-WebRequest -Uri "https://aka.ms/vs/17/release/vs_BuildTools.exe" -OutFile $installer -UseBasicParsing
    Write-Host "Installing MSVC Build Tools..."
    $proc = Start-Process -FilePath $installer -ArgumentList "--quiet", "--wait", "--norestart", "--nocache", "--add", "Microsoft.VisualStudio.Workload.VCTools", "--includeRecommended" -Wait -PassThru
    if ($proc.ExitCode -notin @(0, 3010)) {
        throw "MSVC install failed ($($proc.ExitCode))"
    }
    Refresh-ProcessPath
}

function Ensure-Rust {
    Refresh-ProcessPath
    if ((Get-Command cargo.exe -ErrorAction SilentlyContinue) -and (Get-Command rustc.exe -ErrorAction SilentlyContinue)) {
        return
    }
    Write-Host "Downloading Rust..."
    $rustup = Join-Path $env:TEMP "rustup-init.exe"
    Invoke-WebRequest -Uri "https://win.rustup.rs/x86_64" -OutFile $rustup -UseBasicParsing
    Write-Host "Installing Rust..."
    $proc = Start-Process -FilePath $rustup -ArgumentList "-y", "--default-toolchain", "stable", "--default-host", "x86_64-pc-windows-msvc" -Wait -PassThru
    if ($proc.ExitCode -ne 0) {
        throw "rustup install failed ($($proc.ExitCode))"
    }
    Refresh-ProcessPath
    if (-not (Get-Command cargo.exe -ErrorAction SilentlyContinue)) {
        throw "cargo.exe not found"
    }
}

function Ensure-Python {
    Refresh-ProcessPath
    $py = Get-Command python.exe -ErrorAction SilentlyContinue
    if ($py -and $py.Source -notmatch 'WindowsApps\\python\.exe$') { return $py.Source }
    $pyLauncher = Get-Command py.exe -ErrorAction SilentlyContinue
    if ($pyLauncher) { return $pyLauncher.Source }

    Write-Host "Downloading Python..."
    $pyInst = Join-Path $env:TEMP "python-3.12.8-amd64.exe"
    Invoke-WebRequest -Uri "https://www.python.org/ftp/python/3.12.8/python-3.12.8-amd64.exe" -OutFile $pyInst -UseBasicParsing
    $proc = Start-Process -FilePath $pyInst -ArgumentList "/quiet", "InstallAllUsers=0", "PrependPath=1", "Include_test=0" -Wait -PassThru
    if ($proc.ExitCode -ne 0) {
        throw "Python install failed ($($proc.ExitCode))"
    }
    Refresh-ProcessPath
    $py = Get-Command python.exe -ErrorAction SilentlyContinue
    if (-not $py) { throw "python.exe not found" }
    return $py.Source
}

function Ensure-ServerBuilt {
    param([string]$ServerRoot)
    $bins = @("sonoro-aki-logic.exe", "sonoro-cfgsv.exe", "sonoro-loginsv.exe", "sonoro-gamesv.exe")
    $releaseDir = Join-Path $ServerRoot "target\release"
    $missing = $false
    foreach ($b in $bins) {
        if (-not (Test-Path -LiteralPath (Join-Path $releaseDir $b))) {
            $missing = $true
            break
        }
    }
    if (-not $missing) {
        Write-Host "Server build: ready"
        return
    }

    Ensure-Compiler
    Ensure-Rust

    $msvcScript = Find-MsvcEnvScript
    Write-Host "Building server..."
    Push-Location $ServerRoot
    try {
        if ($msvcScript) {
            cmd.exe /c "`"$msvcScript`" && cargo build --release --workspace"
            if ($LASTEXITCODE -ne 0) { throw "cargo build failed ($LASTEXITCODE)" }
        } else {
            & cargo build --release --workspace
            if ($LASTEXITCODE -ne 0) { throw "cargo build failed ($LASTEXITCODE)" }
        }
    } finally {
        Pop-Location
    }
}

function Wait-HttpHealth {
    param([string]$Url, [int]$TimeoutSec = 30)
    $deadline = (Get-Date).AddSeconds($TimeoutSec)
    while ((Get-Date) -lt $deadline) {
        try {
            $r = Invoke-WebRequest -Uri $Url -TimeoutSec 2 -UseBasicParsing
            if ($r.StatusCode -eq 200) { return $true }
        } catch {}
        Start-Sleep -Milliseconds 500
    }
    return $false
}

function Get-DetectedIps {
    $lanIp = ""
    try {
        $addrs = [System.Net.Dns]::GetHostAddresses([System.Net.Dns]::GetHostName()) |
            Where-Object { $_.AddressFamily -eq [System.Net.Sockets.AddressFamily]::InterNetwork -and -not [System.Net.IPAddress]::IsLoopback($_) }
        foreach ($a in $addrs) {
            $s = $a.IPAddressToString
            if ($s -notmatch '^169\.254\.') { $lanIp = $s; break }
        }
    } catch {}

    $pubIp = ""
    try {
        $pubIp = (Invoke-WebRequest -Uri "https://api.ipify.org" -TimeoutSec 3 -UseBasicParsing).Content.Trim()
    } catch {}

    return @{ LanIp = $lanIp; PublicIp = $pubIp }
}

function Get-AssetsManifest {
    param([string]$ServerRoot)
    try {
        $resp = Invoke-WebRequest -Uri "https://raw.githubusercontent.com/kaaelix/sonoroserver/main/assets.json" -TimeoutSec 4 -UseBasicParsing
        if ($resp.StatusCode -eq 200 -and -not [string]::IsNullOrWhiteSpace($resp.Content)) {
            return ($resp.Content | ConvertFrom-Json)
        }
    } catch {}
    if (-not [string]::IsNullOrWhiteSpace($ServerRoot)) {
        $localJson = Join-Path $ServerRoot "assets.json"
        if (Test-Path -LiteralPath $localJson) {
            try { return (Get-Content -Raw -LiteralPath $localJson | ConvertFrom-Json) } catch {}
        }
    }
    return $null
}

function Download-RepoFile {
    param([string[]]$RawBases, [string]$RelPath, [string]$DestPath, [string]$ExpectedSha)
    $dir = Split-Path -Path $DestPath -Parent
    if (-not [string]::IsNullOrWhiteSpace($dir) -and -not (Test-Path -LiteralPath $dir)) {
        New-Item -ItemType Directory -Path $dir -Force | Out-Null
    }
    $tmp = "$DestPath.tmp"
    foreach ($base in $RawBases) {
        $u = ($base.TrimEnd('/')) + "/" + $RelPath
        try {
            Remove-Item -LiteralPath $tmp -Force -ErrorAction SilentlyContinue
            Invoke-WebRequest -Uri $u -OutFile $tmp -TimeoutSec 20 -UseBasicParsing
            if (-not [string]::IsNullOrWhiteSpace($ExpectedSha)) {
                $actual = (Get-FileHash -LiteralPath $tmp -Algorithm SHA256).Hash.ToLowerInvariant()
                if ($actual -ne $ExpectedSha.ToLowerInvariant()) { throw "SHA256 mismatch for $RelPath" }
            }
            Move-Item -LiteralPath $tmp -Destination $DestPath -Force
            return $true
        } catch {
            Remove-Item -LiteralPath $tmp -Force -ErrorAction SilentlyContinue
        }
    }
    throw "Failed to download $RelPath"
}

function Ensure-ServerProject {
    param([string]$ServerRoot, $Manifest)
    if ($null -eq $Manifest -or $null -eq $Manifest.server -or $null -eq $Manifest.server.files) {
        return $ServerRoot
    }

    $srv = $Manifest.server
    $rawBases = @()
    foreach ($b in $srv.raw_bases) { if (-not [string]::IsNullOrWhiteSpace([string]$b)) { $rawBases += [string]$b } }
    if ($rawBases.Count -eq 0) {
        $rawBases = @("https://raw.githubusercontent.com/kaaelix/sonoroserver/main")
    }

    $remoteVer = [string]$srv.version
    $isFresh = [string]::IsNullOrWhiteSpace($ServerRoot) -or -not (Test-Path -LiteralPath (Join-Path $ServerRoot "Cargo.toml"))
    if ($isFresh) {
        $batDir = if (-not [string]::IsNullOrWhiteSpace($env:LAUNCH_BAT_DIR)) { $env:LAUNCH_BAT_DIR.TrimEnd('\', '/') } else { (Get-Location).Path }
        $targetDir = if ([string]::IsNullOrWhiteSpace($ServerRoot)) { $batDir } else { $ServerRoot }
        Write-Host "Server project not found in $targetDir (BinData excluded; uses assets.db)."
        $ans = Read-Host "Download server files (v$remoteVer)? [Y/n]"
        if (-not ([string]::IsNullOrWhiteSpace($ans) -or $ans.Trim() -match '^(y|yes)$')) {
            throw "Server project files required."
        }
        $ServerRoot = $targetDir
    }

    $verFile = Join-Path $ServerRoot ".server.version"
    $localVer = ""
    if (Test-Path -LiteralPath $verFile) {
        $localVer = (Get-Content -Raw -LiteralPath $verFile).Trim()
    } elseif (-not $isFresh) {
        $localJsonPath = Join-Path $ServerRoot "assets.json"
        if (Test-Path -LiteralPath $localJsonPath) {
            try { $localVer = [string]((Get-Content -Raw -LiteralPath $localJsonPath | ConvertFrom-Json).server.version) } catch {}
        }
    }

    $requiredMissing = $false
    foreach ($req in @("start-private-server.sh", "stop-private-server.sh", "proxy/server_manager.py", "proxy/modified_3.8_index.json", "proxy/encrypted_3.8_index.b64", "state/gateway/client_public_key.der")) {
        $rp = Join-Path $ServerRoot ($req -replace '/', [System.IO.Path]::DirectorySeparatorChar)
        if (-not (Test-Path -LiteralPath $rp)) {
            $requiredMissing = $true
            break
        }
    }

    if (-not $isFresh -and -not $requiredMissing -and $localVer -and $localVer -eq $remoteVer) {
        Write-Host "Server: up to date (v$remoteVer)"
        return $ServerRoot
    }

    $changed = [System.Collections.Generic.List[object]]::new()
    foreach ($prop in $srv.files.PSObject.Properties) {
        $rel = [string]$prop.Name
        if ($rel.StartsWith("assets/BinData/") -or $rel -eq "assets/assets.db") { continue }
        $expected = ([string]$prop.Value).ToLowerInvariant()
        $localPath = Join-Path $ServerRoot ($rel -replace '/', [System.IO.Path]::DirectorySeparatorChar)
        $needs = $true
        if (Test-Path -LiteralPath $localPath) {
            try {
                $actual = (Get-FileHash -LiteralPath $localPath -Algorithm SHA256).Hash.ToLowerInvariant()
                if ($actual -eq $expected) { $needs = $false }
            } catch {}
        }
        if ($needs) {
            $changed.Add(@{ Rel = $rel; Path = $localPath; Sha = $expected })
        }
    }

    if ($changed.Count -eq 0) {
        if (-not [string]::IsNullOrWhiteSpace($remoteVer)) {
            [System.IO.File]::WriteAllText($verFile, $remoteVer, [System.Text.UTF8Encoding]::new($false))
        }
        Write-Host "Server: up to date (v$remoteVer)"
        return $ServerRoot
    }

    if (-not $isFresh) {
        $curLabel = if ($localVer) { "v$localVer" } else { "local" }
        Write-Host "Server update available: $curLabel -> v$remoteVer ($($changed.Count) changed files, BinData skipped)"
        $ans = Read-Host "Update changed files now? [y/N]"
        if ([string]::IsNullOrWhiteSpace($ans) -or $ans.Trim() -notmatch '^(y|yes)$') {
            Write-Host "Keeping current server files."
            return $ServerRoot
        }
    }

    $needRebuild = $false
    $selfUpdated = $false
    $i = 0
    foreach ($item in $changed) {
        $i++
        Write-Host ("[$i/$($changed.Count)] $($item.Rel)")
        Download-RepoFile -RawBases $rawBases -RelPath $item.Rel -DestPath $item.Path -ExpectedSha $item.Sha | Out-Null
        if ($item.Rel -match '(\.rs$|Cargo\.toml$|Cargo\.lock$)') { $needRebuild = $true }
        if ($item.Rel -eq "launch.bat") { $selfUpdated = $true }
    }

    [System.IO.File]::WriteAllText($verFile, $remoteVer, [System.Text.UTF8Encoding]::new($false))
    $manifestJson = $Manifest | ConvertTo-Json -Depth 6
    [System.IO.File]::WriteAllText((Join-Path $ServerRoot "assets.json"), $manifestJson, [System.Text.UTF8Encoding]::new($false))

    if ($needRebuild -and -not $isFresh) {
        $relDir = Join-Path $ServerRoot "target\release"
        foreach ($b in @("sonoro-aki-logic.exe", "sonoro-cfgsv.exe", "sonoro-loginsv.exe", "sonoro-gamesv.exe")) {
            $bp = Join-Path $relDir $b
            if (Test-Path -LiteralPath $bp) { Remove-Item -LiteralPath $bp -Force -ErrorAction SilentlyContinue }
        }
    }
    if ($selfUpdated -and -not $isFresh) {
        Write-Host "launch.bat updated. Please re-run launch.bat."
        Read-Host "Press Enter to exit"
        exit 0
    }
    return $ServerRoot
}

function Download-AssetsDb {
    param($Manifest, [string]$DbPath, [string]$VerFile)
    $urls = [System.Collections.Generic.List[string]]::new()
    if ($Manifest.url) { $urls.Add([string]$Manifest.url) }
    if ($Manifest.mirrors) {
        foreach ($m in $Manifest.mirrors) {
            if (-not [string]::IsNullOrWhiteSpace([string]$m)) { $urls.Add([string]$m) }
        }
    }
    if ($urls.Count -eq 0) { throw "No assets.db URL in assets.json" }

    $dir = Split-Path -Path $DbPath -Parent
    if (-not (Test-Path -LiteralPath $dir)) { New-Item -ItemType Directory -Path $dir -Force | Out-Null }
    $tmpPath = "$DbPath.tmp"

    foreach ($u in $urls) {
        Write-Host "Downloading assets.db from $u..."
        try {
            Remove-Item -LiteralPath $tmpPath -Force -ErrorAction SilentlyContinue
            $curlExe = Get-Command curl.exe -ErrorAction SilentlyContinue
            if ($curlExe) {
                & $curlExe.Source -fL --progress-bar -o $tmpPath $u
                if ($LASTEXITCODE -ne 0) { throw "curl exit $LASTEXITCODE" }
            } else {
                Invoke-WebRequest -Uri $u -OutFile $tmpPath -UseBasicParsing
            }
            if ($Manifest.sha256) {
                $actual = (Get-FileHash -LiteralPath $tmpPath -Algorithm SHA256).Hash.ToLowerInvariant()
                $expected = ([string]$Manifest.sha256).ToLowerInvariant()
                if ($actual -ne $expected) { throw "SHA256 mismatch ($actual != $expected)" }
            }
            Move-Item -LiteralPath $tmpPath -Destination $DbPath -Force
            $fi = Get-Item -LiteralPath $DbPath
            $meta = [PSCustomObject]@{
                version = [string]$Manifest.version
                sha256 = ([string]$Manifest.sha256).ToLowerInvariant()
                size = [int64]$fi.Length
                mtime = [int64]$fi.LastWriteTimeUtc.ToFileTimeUtc()
            } | ConvertTo-Json
            [System.IO.File]::WriteAllText($VerFile, $meta, [System.Text.UTF8Encoding]::new($false))
            Write-Host "assets.db ready (v$($Manifest.version))"
            return $true
        } catch {
            Write-Host "Download failed: $($_.Exception.Message)"
            Remove-Item -LiteralPath $tmpPath -Force -ErrorAction SilentlyContinue
        }
    }
    throw "Failed to download assets.db"
}

function Ensure-AssetsDb {
    param([string]$ServerRoot, $Manifest)
    if ($null -eq $Manifest) { $Manifest = Get-AssetsManifest -ServerRoot $ServerRoot }
    $manifest = $Manifest
    if ($null -eq $manifest) {
        Write-Host "assets.json unavailable; skipping assets check."
        return
    }

    $assetsDir = Join-Path $ServerRoot "assets"
    $dbPath = Join-Path $assetsDir "assets.db"
    $verFile = Join-Path $assetsDir "assets.version.json"

    if (-not (Test-Path -LiteralPath $dbPath) -or (Get-Item -LiteralPath $dbPath).Length -le 0) {
        $sizeMb = [math]::Round(([double]$manifest.size / 1MB), 1)
        Write-Host "assets/assets.db not found (v$($manifest.version), ${sizeMb} MB)."
        $ans = Read-Host "Download assets.db now? [Y/n]"
        if ([string]::IsNullOrWhiteSpace($ans) -or $ans.Trim() -match '^(y|yes)$') {
            Download-AssetsDb -Manifest $manifest -DbPath $dbPath -VerFile $verFile | Out-Null
            return
        }
        throw "assets/assets.db required to start local server."
    }

    $fi = Get-Item -LiteralPath $dbPath
    $localVer = ""
    $localHash = ""
    if (Test-Path -LiteralPath $verFile) {
        try {
            $vf = Get-Content -Raw -LiteralPath $verFile | ConvertFrom-Json
            if ([int64]$vf.size -eq [int64]$fi.Length -and [int64]$vf.mtime -eq [int64]$fi.LastWriteTimeUtc.ToFileTimeUtc()) {
                $localVer = [string]$vf.version
                $localHash = ([string]$vf.sha256).ToLowerInvariant()
            }
        } catch {}
    }

    if ([string]::IsNullOrWhiteSpace($localHash)) {
        $localHash = (Get-FileHash -LiteralPath $dbPath -Algorithm SHA256).Hash.ToLowerInvariant()
        if ($manifest.sha256 -and $localHash -eq ([string]$manifest.sha256).ToLowerInvariant()) {
            $localVer = [string]$manifest.version
            $meta = [PSCustomObject]@{
                version = $localVer
                sha256 = $localHash
                size = [int64]$fi.Length
                mtime = [int64]$fi.LastWriteTimeUtc.ToFileTimeUtc()
            } | ConvertTo-Json
            [System.IO.File]::WriteAllText($verFile, $meta, [System.Text.UTF8Encoding]::new($false))
        }
    }

    $targetHash = if ($manifest.sha256) { ([string]$manifest.sha256).ToLowerInvariant() } else { "" }
    $targetVer = [string]$manifest.version
    if (($targetHash -and $localHash -eq $targetHash) -or ($localVer -and $localVer -eq $targetVer)) {
        Write-Host "assets.db: up to date (v$targetVer)"
        return
    }

    $curLabel = if ($localVer) { "v$localVer" } else { "local" }
    $sizeMb = [math]::Round(([double]$manifest.size / 1MB), 1)
    Write-Host "assets.db update available: $curLabel -> v$targetVer (${sizeMb} MB)"
    $ans = Read-Host "Update assets.db now? [y/N]"
    if (-not [string]::IsNullOrWhiteSpace($ans) -and $ans.Trim() -match '^(y|yes)$') {
        Download-AssetsDb -Manifest $manifest -DbPath $dbPath -VerFile $verFile | Out-Null
    } else {
        Write-Host "Keeping current assets.db."
    }
}

function Start-LocalServer {
    param([string]$ServerRoot, [string]$BindHost, [string]$AdvertiseIp, $Manifest)
    Ensure-AssetsDb -ServerRoot $ServerRoot -Manifest $Manifest
    Ensure-ServerBuilt -ServerRoot $ServerRoot
    $pyBin = Ensure-Python
    foreach ($sslDir in @("C:\Program Files\Git\usr\bin", "C:\Program Files\Git\mingw64\bin", "C:\Program Files\OpenSSL-Win64\bin")) {
        if ((Test-Path -LiteralPath $sslDir) -and ($env:Path -notlike "*$sslDir*")) { $env:Path = "$sslDir;$env:Path" }
    }
    $mgrScript = Find-ServerManagerScript -ServerRoot $ServerRoot
    if (-not $mgrScript) {
        throw "server_manager.py not found in $ServerRoot\proxy or $ServerRoot."
    }

    $logDir = Join-Path $ServerRoot "logs"
    if (-not (Test-Path -LiteralPath $logDir)) { New-Item -ItemType Directory -Path $logDir -Force | Out-Null }
    $releaseDir = Join-Path $ServerRoot "target\release"
    $stateArg = Join-Path $ServerRoot "state"
    $env:GAMESV_STATE_DIR = $stateArg

    $procs = [System.Collections.Generic.List[System.Diagnostics.Process]]::new()
    $specs = @(
        @{ Name = "sonoro-aki-logic"; Exe = (Join-Path $releaseDir "sonoro-aki-logic.exe"); Args = @(); Log = "aki-logic" },
        @{ Name = "sonoro-cfgsv"; Exe = (Join-Path $releaseDir "sonoro-cfgsv.exe"); Args = @("-s", $stateArg, "-l", "${BindHost}:15500"); Log = "cfgsv" },
        @{ Name = "sonoro-loginsv"; Exe = (Join-Path $releaseDir "sonoro-loginsv.exe"); Args = @("-s", $stateArg, "-l", "${BindHost}:10001", "-g", "${AdvertiseIp}:13100"); Log = "loginsv" },
        @{ Name = "sonoro-gamesv"; Exe = (Join-Path $releaseDir "sonoro-gamesv.exe"); Args = @("-s", $stateArg, "-b", "${BindHost}:13100", "-g", "127.0.0.1:13101"); Log = "gamesv" }
    )

    foreach ($s in $specs) {
        $outLog = Join-Path $logDir "$($s.Log).out.log"
        $errLog = Join-Path $logDir "$($s.Log).err.log"
        Write-Host "Starting $($s.Name)..."
        $p = Start-Process -FilePath $s.Exe -ArgumentList $s.Args -WorkingDirectory $ServerRoot -RedirectStandardOutput $outLog -RedirectStandardError $errLog -WindowStyle Hidden -PassThru
        $procs.Add($p)
    }

    $mgrArgs = @($mgrScript, "--host", $AdvertiseIp, "--login-port", "5500", "--proxy-port", "8080", "--socks-port", "1080", "--gateway-port", "13100", "--loginsv-url", "http://127.0.0.1:10001", "--gm-url", "http://127.0.0.1:13101")
    Write-Host "Starting server_manager.py..."
    $mgrOut = Join-Path $logDir "server_manager.out.log"
    $mgrErr = Join-Path $logDir "server_manager.err.log"
    $pMgr = Start-Process -FilePath $pyBin -ArgumentList $mgrArgs -WorkingDirectory (Split-Path -Path $mgrScript -Parent) -RedirectStandardOutput $mgrOut -RedirectStandardError $mgrErr -WindowStyle Hidden -PassThru
    $procs.Add($pMgr)

    if (-not (Wait-HttpHealth -Url "http://127.0.0.1:13101/health" -TimeoutSec 30)) {
        Stop-LocalServer -Procs $procs
        throw "gamesv failed to start ($logDir)"
    }
    if (-not (Wait-HttpHealth -Url "http://127.0.0.1:5500/health" -TimeoutSec 20)) {
        Stop-LocalServer -Procs $procs
        throw "server_manager.py failed to start ($logDir)"
    }
    return $procs
}

function Stop-LocalServer {
    param([System.Collections.Generic.List[System.Diagnostics.Process]]$Procs)
    if ($null -eq $Procs) { return }
    foreach ($p in $Procs) {
        try {
            if (-not $p.HasExited) { Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue }
        } catch {}
    }
}

function Launch-GameClient {
    param([string]$ProxyIp, [string]$SavedExe, [string]$SaveIp, [string]$ServerRoot, [string]$SaveVpnLink = "")
    $exePath = Find-GameExe -SavedExe $SavedExe
    while (-not $exePath) {
        $manual = Read-Host "Game not found. Enter game folder or Client-Win64-Shipping.exe path"
        $exePath = Resolve-ExePath $manual
    }

    $win64Dir = Split-Path -Path $exePath -Parent
    $clientDir = Split-Path -Path (Split-Path -Path $win64Dir -Parent) -Parent
    $engineIni = Join-Path $clientDir "Saved\Config\WindowsNoEditor\Engine.ini"

    Write-Host "EXE: $exePath"
    Patch-EngineIni -IniPath $engineIni
    if (-not [string]::IsNullOrWhiteSpace($env:LOCALAPPDATA)) {
        $appDataIni = Join-Path $env:LOCALAPPDATA "Wuthering Waves\Saved\Config\WindowsNoEditor\Engine.ini"
        if (Test-Path -LiteralPath $appDataIni) { Patch-EngineIni -IniPath $appDataIni }
    }

    Save-Config -ExePath $exePath -Ip $SaveIp -ServerRoot $ServerRoot -VpnLink $SaveVpnLink

    $proxyUrl = "http://${ProxyIp}:8080"
    $inetKey = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Internet Settings"
    $prev = Get-ItemProperty -Path $inetKey -ErrorAction SilentlyContinue
    $prevEnable = if ($null -ne $prev.ProxyEnable) { [int]$prev.ProxyEnable } else { 0 }
    $prevServer = if ($null -ne $prev.ProxyServer) { [string]$prev.ProxyServer } else { "" }
    $prevOverride = if ($null -ne $prev.ProxyOverride) { [string]$prev.ProxyOverride } else { "" }

    try {
        Set-ItemProperty -Path $inetKey -Name ProxyEnable -Value 1
        Set-ItemProperty -Path $inetKey -Name ProxyServer -Value "${ProxyIp}:8080"
        Set-ItemProperty -Path $inetKey -Name ProxyOverride -Value "<local>"

        $env:HTTP_PROXY = $proxyUrl
        $env:HTTPS_PROXY = $proxyUrl

        Write-Host "In-game Cheat / GM Panel: open Notices / Announcements menu (or http://${ProxyIp}:5500/gm in browser)"
        Write-Host "Launching Client-Win64-Shipping.exe -> ${ProxyIp}:8080"
        $proc = Start-Process -FilePath $exePath -ArgumentList "-httpproxy=$proxyUrl", "-NoLauncher" -WorkingDirectory $win64Dir -PassThru
        $proc.WaitForExit()
    } finally {
        Set-ItemProperty -Path $inetKey -Name ProxyEnable -Value $prevEnable
        if ($prevServer -ne "") { Set-ItemProperty -Path $inetKey -Name ProxyServer -Value $prevServer }
        else { Remove-ItemProperty -Path $inetKey -Name ProxyServer -ErrorAction SilentlyContinue }
        if ($prevOverride -ne "") { Set-ItemProperty -Path $inetKey -Name ProxyOverride -Value $prevOverride }
        else { Remove-ItemProperty -Path $inetKey -Name ProxyOverride -ErrorAction SilentlyContinue }
    }
}

$cfg = Load-Config
$savedIp = if ([string]::IsNullOrWhiteSpace($cfg.PublicIp)) { $DefaultRemoteIp } else { $cfg.PublicIp }
$savedVpn = if ($cfg.PSObject.Properties["VpnLink"]) { [string]$cfg.VpnLink } else { "" }

if ($script:AutoConnect) {
    $sbProc = $null
    try {
        if (-not [string]::IsNullOrWhiteSpace($savedVpn)) {
            $sbProc = Start-SingBox -VpnLink $savedVpn -TargetHost $savedIp
        }
        if (-not (Test-ServerAlive -Ip $savedIp)) {
            Read-Host "Press Enter to exit"
            exit 1
        }
        Launch-GameClient -ProxyIp $savedIp -SavedExe $cfg.GameExePath -SaveIp $savedIp -ServerRoot $cfg.ServerRoot -SaveVpnLink $savedVpn
    } finally {
        Stop-SingBox -Proc $sbProc
    }
    exit 0
}

Write-Host "1. Connect Server"
Write-Host "2. Local Server"
$modeRaw = Read-Host "Choice [1]"
$mode = if ([string]::IsNullOrWhiteSpace($modeRaw)) { "1" } else { $modeRaw.Trim() }

if ($mode -eq "1") {
    $inputIpOrVpn = Read-Host "Server IP or VPN link (hy2/vless/vmess/trojan/ss/socks) [$savedIp]"
    $targetIp = $savedIp
    $vpnLink = $savedVpn

    if (Test-VpnLinkInput -Text $inputIpOrVpn) {
        $vpnLink = $inputIpOrVpn.Trim().Trim('"')
        $parsedVpn = ConvertFrom-VpnLinkToSpec -VpnInput $vpnLink
        Write-Host "VPN detected: $($parsedVpn.Type) -> $($parsedVpn.Server):$($parsedVpn.Port) ($($parsedVpn.Tag))"
        $inputTarget = Read-Host "Server IP [$savedIp] (use 127.0.0.1 if server runs on VPN host loopback)"
        $targetIp = if ([string]::IsNullOrWhiteSpace($inputTarget)) { $savedIp } else { $inputTarget.Trim() }
    } else {
        $targetIp = if ([string]::IsNullOrWhiteSpace($inputIpOrVpn)) { $savedIp } else { $inputIpOrVpn.Trim() }
        $vpnHint = if ([string]::IsNullOrWhiteSpace($savedVpn)) { "none" } else { try { $pv = ConvertFrom-VpnLinkToSpec -VpnInput $savedVpn; "$($pv.Type): $($pv.Tag)" } catch { "saved" } }
        $inputVpn = Read-Host "VPN link (hy2/vless/vmess/trojan/ss/socks, Enter = keep, 'off' = disable) [$vpnHint]"
        if (-not [string]::IsNullOrWhiteSpace($inputVpn)) {
            $tv = $inputVpn.Trim()
            if ($tv -match '^(?i)(off|none|clear|disable|-)$') {
                $vpnLink = ""
            } else {
                $vpnLink = $tv.Trim('"')
                $null = ConvertFrom-VpnLinkToSpec -VpnInput $vpnLink
            }
        }
    }

    Save-Config -ExePath $cfg.GameExePath -Ip $targetIp -ServerRoot $cfg.ServerRoot -VpnLink $vpnLink

    $needsTun = (-not [string]::IsNullOrWhiteSpace($vpnLink)) -and (-not (Test-LoopbackTarget -TargetHost $targetIp))
    if ($needsTun -and -not (Test-IsAdmin)) {
        Write-Host "sing-box TUN mode requires Administrator privileges. Requesting elevation..."
        try {
            $elev = Start-Process -FilePath "cmd.exe" -ArgumentList "/c", "`"`"$env:LAUNCH_BAT_FILE`" --auto-connect `"$ConfigFile`"`"" -Verb RunAs -Wait -PassThru
            exit $elev.ExitCode
        } catch {
            Write-Host "Elevation failed or cancelled: $($_.Exception.Message)"
            Read-Host "Press Enter to exit"
            exit 1
        }
    }

    $sbProc = $null
    try {
        if (-not [string]::IsNullOrWhiteSpace($vpnLink)) {
            $sbProc = Start-SingBox -VpnLink $vpnLink -TargetHost $targetIp
        }
        if (-not (Test-ServerAlive -Ip $targetIp)) {
            Read-Host "Press Enter to exit"
            exit 1
        }
        Launch-GameClient -ProxyIp $targetIp -SavedExe $cfg.GameExePath -SaveIp $targetIp -ServerRoot $cfg.ServerRoot -SaveVpnLink $vpnLink
    } finally {
        Stop-SingBox -Proc $sbProc
    }
    exit 0
}

if ($mode -ne "2") {
    Write-Host "Invalid choice."
    exit 1
}

$serverRoot = Find-ServerRoot -SavedRoot $cfg.ServerRoot
$manifest = Get-AssetsManifest -ServerRoot $serverRoot
$serverRoot = Ensure-ServerProject -ServerRoot $serverRoot -Manifest $manifest
while (-not $serverRoot) {
    $manualRoot = Read-Host "Enter wuwa-server folder path"
    if (-not [string]::IsNullOrWhiteSpace($manualRoot)) {
        $cand = $manualRoot.Trim().Trim('"')
        if (Test-Path -LiteralPath (Join-Path $cand "Cargo.toml")) { $serverRoot = $cand }
    }
}

Write-Host "1. Solo (127.0.0.1)"
Write-Host "2. Co-op"
$hostModeRaw = Read-Host "Choice [1]"
$hostMode = if ([string]::IsNullOrWhiteSpace($hostModeRaw)) { "1" } else { $hostModeRaw.Trim() }

$bindHost = "127.0.0.1"
$advertiseIp = "127.0.0.1"
if ($hostMode -eq "2") {
    $bindHost = "0.0.0.0"
    $ips = Get-DetectedIps
    if ($ips.LanIp) { Write-Host "LAN IP: $($ips.LanIp)" }
    if ($ips.PublicIp) { Write-Host "Public IP: $($ips.PublicIp)" }
    $defaultAdv = if ($ips.PublicIp) { $ips.PublicIp } elseif ($ips.LanIp) { $ips.LanIp } else { "127.0.0.1" }
    $advInput = Read-Host "Host IP [$defaultAdv]"
    $advertiseIp = if ([string]::IsNullOrWhiteSpace($advInput)) { $defaultAdv } else { $advInput.Trim() }
}

$serverProcs = $null
try {
    $serverProcs = Start-LocalServer -ServerRoot $serverRoot -BindHost $bindHost -AdvertiseIp $advertiseIp -Manifest $manifest
    Write-Host "Server ready."

    if ($hostMode -eq "2") {
        Write-Host "Friend IP: $advertiseIp"
        Write-Host "Ports: 5500/TCP, 8080/TCP, 13100/UDP (optional: 1080/TCP+UDP)"
    }

    $launchChoice = Read-Host "Launch game? [Y/n]"
    if ([string]::IsNullOrWhiteSpace($launchChoice) -or $launchChoice.Trim() -match '^(y|yes)$') {
        Launch-GameClient -ProxyIp "127.0.0.1" -SavedExe $cfg.GameExePath -SaveIp $cfg.PublicIp -ServerRoot $serverRoot -SaveVpnLink $savedVpn
        if ($hostMode -eq "2") {
            Read-Host "Press Enter to stop server"
        }
    } else {
        Save-Config -ExePath $cfg.GameExePath -Ip $cfg.PublicIp -ServerRoot $serverRoot -VpnLink $savedVpn
        Read-Host "Press Enter to stop server"
    }
} finally {
    Stop-LocalServer -Procs $serverProcs
}
