#Requires -Version 7.0
[CmdletBinding()]
param(
    [string] $Tag = '',
    [string] $ManualVersion = '',
    [string] $GitHubOutput = ''
)

$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $PSScriptRoot

# 1. Read `version = "..."` strictly inside the [package] section of Cargo.toml.
$cargoPath = Join-Path $repo 'Cargo.toml'
$cargoLines = Get-Content -LiteralPath $cargoPath -Encoding utf8
$inPackage = $false
$cargoVersion = $null
foreach ($line in $cargoLines) {
    if ($line -match '^\s*\[([^\]]+)\]\s*$') {
        $inPackage = ($matches[1].Trim() -eq 'package')
        continue
    }
    if ($inPackage -and $line -match '^\s*version\s*=\s*"([^"]+)"\s*$') {
        $cargoVersion = $matches[1].Trim()
        break
    }
}
if (-not $cargoVersion) {
    throw '无法从 Cargo.toml 的 [package] 段读取版本号。'
}
if ($cargoVersion -notmatch '^(\d+)\.(\d+)\.(\d+)(?:-[0-9A-Za-z.-]+)?$') {
    throw "Cargo.toml 版本号格式不支持：$cargoVersion"
}
$major = [int]$matches[1]
$minor = [int]$matches[2]
$patch = [int]$matches[3]
foreach ($n in @($major, $minor, $patch)) {
    if ($n -lt 0 -or $n -gt 65535) {
        throw "Cargo.toml 版本号数字段超出 Windows 版本范围 (0..65535)：$cargoVersion"
    }
}
$cargoBase = "$major.$minor.$patch"
$cargoCommaPrefix = "$major,$minor,$patch,"

# 2. Verify all three version fields in resources.rc match Cargo.toml.
$rcPath = Join-Path $repo 'resources.rc'
$rcText = Get-Content -LiteralPath $rcPath -Raw -Encoding utf8

$rcMatch = [regex]::Match($rcText, 'VALUE\s+"FileVersion",\s*"([^"\\]+)\\0"')
if (-not $rcMatch.Success) {
    throw '无法从 resources.rc 读取 FileVersion。'
}
$rcVersion = $rcMatch.Groups[1].Value.Trim()
if ($rcVersion -ne $cargoBase) {
    throw "resources.rc 的 FileVersion ($rcVersion) 与 Cargo.toml ($cargoBase) 不一致，请先同步版本号。"
}

$rcFileVerMatch = [regex]::Match($rcText, '(?m)^\s*FILEVERSION\s+(\d+,\d+,\d+,\d+)\s*$')
if (-not $rcFileVerMatch.Success) {
    throw '无法从 resources.rc 读取 FILEVERSION。'
}
$rcFileVersion = $rcFileVerMatch.Groups[1].Value.Trim()
if (-not $rcFileVersion.StartsWith($cargoCommaPrefix)) {
    throw "resources.rc 的 FILEVERSION ($rcFileVersion) 与 Cargo.toml ($cargoBase) 不一致，请先同步版本号。"
}

$rcProdVerMatch = [regex]::Match($rcText, '(?m)^\s*PRODUCTVERSION\s+(\d+,\d+,\d+,\d+)\s*$')
if (-not $rcProdVerMatch.Success) {
    throw '无法从 resources.rc 读取 PRODUCTVERSION。'
}
$rcProductVersion = $rcProdVerMatch.Groups[1].Value.Trim()
if (-not $rcProductVersion.StartsWith($cargoCommaPrefix)) {
    throw "resources.rc 的 PRODUCTVERSION ($rcProductVersion) 与 Cargo.toml ($cargoBase) 不一致，请先同步版本号。"
}

# 3. Verify default -Version in packaging/Build-Windows.ps1 matches Cargo.toml.
$buildScriptPath = Join-Path $repo 'packaging\Build-Windows.ps1'
$buildScriptText = Get-Content -LiteralPath $buildScriptPath -Raw -Encoding utf8
$buildVerMatch = [regex]::Match($buildScriptText, "\[string\]\s*\`$Version\s*=\s*'([^']+)'")
if (-not $buildVerMatch.Success) {
    throw '无法从 packaging/Build-Windows.ps1 读取默认 -Version 参数。'
}
$buildScriptVersion = $buildVerMatch.Groups[1].Value.Trim()
if ($buildScriptVersion -notmatch '^\d{1,5}\.\d{1,5}\.\d{1,5}\.\d{1,5}$' -or -not $buildScriptVersion.StartsWith("$cargoBase.")) {
    throw "packaging/Build-Windows.ps1 的默认版本 ($buildScriptVersion) 与 Cargo.toml ($cargoBase) 不一致，请先同步版本号。"
}

# 4. Determine release metadata from Tag, ManualVersion, or Cargo.toml base.
$trimmedTag = $Tag.Trim()
$trimmedManual = $ManualVersion.Trim()
if ($trimmedTag) {
    if ($trimmedTag -notmatch '^v(\d+)\.(\d+)\.(\d+)(?:\.(\d+))?(?:-([0-9A-Za-z.-]+))?$') {
        throw "非法版本 Tag：$trimmedTag（预期格式如 v1.3.7、v1.3.7.0 或 v1.4.0-rc.1）"
    }
    $tMajor = [int]$matches[1]
    $tMinor = [int]$matches[2]
    $tPatch = [int]$matches[3]
    $tRev = if ($matches[4]) { [int]$matches[4] } else { 0 }
    $suffix = $matches[5]
    foreach ($n in @($tMajor, $tMinor, $tPatch, $tRev)) {
        if ($n -lt 0 -or $n -gt 65535) {
            throw "版本号数字段超出 Windows 版本范围 (0..65535)：$trimmedTag"
        }
    }
    $tagBase = "$tMajor.$tMinor.$tPatch"
    if ($tagBase -ne $cargoBase) {
        throw "Tag 版本 ($tagBase) 与 Cargo.toml 基础版本 ($cargoBase) 不一致，请同步 Cargo.toml、Cargo.lock、resources.rc 与 packaging/Build-Windows.ps1 后再打 Tag。"
    }
    $winVersion = "$tMajor.$tMinor.$tPatch.$tRev"
    $prerelease = if ($suffix) { 'true' } else { 'false' }
    $isTag = 'true'
    $Tag = $trimmedTag
} elseif ($trimmedManual) {
    if ($trimmedManual -notmatch '^(\d{1,5})\.(\d{1,5})\.(\d{1,5})\.(\d{1,5})$') {
        throw "手动传入的 version 格式无效：$trimmedManual（预期四段式如 $cargoBase.0）"
    }
    foreach ($part in $trimmedManual.Split('.')) {
        if ([int]$part -gt 65535) {
            throw "手动传入的 version 数字段超出 65535：$trimmedManual"
        }
    }
    $winVersion = $trimmedManual
    $prerelease = 'false'
    $isTag = 'false'
    $Tag = ''
} else {
    $winVersion = "$cargoBase.0"
    $prerelease = 'false'
    $isTag = 'false'
    $Tag = ''
}

Write-Host "cargo_version=$cargoVersion"
Write-Host "rc_version=$rcVersion"
Write-Host "rc_fileversion=$rcFileVersion"
Write-Host "rc_productversion=$rcProductVersion"
Write-Host "build_script_version=$buildScriptVersion"
Write-Host "win_version=$winVersion"
Write-Host "is_tag=$isTag"
Write-Host "tag=$Tag"
Write-Host "prerelease=$prerelease"

if ($GitHubOutput) {
    @(
        "cargo_version=$cargoVersion"
        "is_tag=$isTag"
        "tag=$Tag"
        "win_version=$winVersion"
        "prerelease=$prerelease"
    ) | Add-Content -LiteralPath $GitHubOutput -Encoding utf8NoBOM
}
