param(
    [switch]$Check,
    [switch]$Force,
    [string]$CacheDir = ""
)
$ErrorActionPreference = 'Continue'
$Pin = 'v2026.23.1'
$Version = '2026.23.1'
$scriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$repoRoot = Split-Path -Parent $scriptDir
if (-not $CacheDir) { $CacheDir = Join-Path $repoRoot 'target\shader-toolchain' }
$installDir = Join-Path $CacheDir "slang-$Version"

$arch =
    if ($env:PROCESSOR_ARCHITECTURE -eq 'ARM64' -or $env:PROCESSOR_ARCHITEW6432 -eq 'ARM64') { 'aarch64' }
    elseif ($env:PROCESSOR_ARCHITECTURE -eq 'x86') { 'x86' }
    else { 'x86_64' }
$hostKey = "windows-$arch"
$assets = @{
    'windows-x86_64' = @{
        url = 'https://github.com/shader-slang/slang/releases/download/v2026.23.1/slang-2026.23.1-windows-x86_64.zip'
        archiveSha256 = '88957ECBD51E0C45F6EAB1C884138DC8A8F77A7F6B8963C9F01931A12E2ECA43'
        slangcSha256 = 'D77FB39A8CB8E6B05B63DB17C3E379F8CBDA350E72F7E339FD172CE24C99BB4F'
        slangc = 'bin\slangc.exe'
        kind = 'zip'
    }
    'windows-aarch64' = @{
        url = 'https://github.com/shader-slang/slang/releases/download/v2026.23.1/slang-2026.23.1-windows-aarch64.zip'
        archiveSha256 = '4107778886D39BEA591DCB11CB74A2CB9AD85416FD76511489FA1C4D7B359C6A'
        slangcSha256 = 'D1D9106B03B932A0F675D2BCF21A241697CAF67D0737CFA687D1DE2064AB5EC2'
        slangc = 'bin\slangc.exe'
        kind = 'zip'
    }
}
if (-not $assets.ContainsKey($hostKey)) {
    Write-Error "shader-toolchain: 不支持的宿主平台 $hostKey（支持 windows-x86_64/windows-aarch64）"
    exit 2
}
$asset = $assets[$hostKey]
$slangcPath = Join-Path $installDir $asset.slangc

if ((Test-Path $slangcPath) -and -not $Force) {
    $actual = (Get-FileHash $slangcPath -Algorithm SHA256).Hash
    if ($actual -eq $asset.slangcSha256) {
        if ($Check) { Write-Output "PASS shader-toolchain $hostKey $slangcPath" }
        else { Write-Output $slangcPath }
        exit 0
    }
    Write-Error "shader-toolchain: 已存在 slangc 的 sha256 不符（$slangcPath）。用 -Force 重新下载。"
    exit 1
}

if ($Check) {
    Write-Error "shader-toolchain: 未安装 pin slangc $Pin（$slangcPath）；先运行 tools/install-shader-toolchain.ps1"
    exit 1
}

$workDir = Join-Path $CacheDir 'downloads'
New-Item -ItemType Directory -Force -Path $workDir | Out-Null
$archive = Join-Path $workDir ($asset.url.Split('/')[-1])
if (-not (Test-Path $archive) -or $Force) {
    Write-Output "downloading $($asset.url)"
    $downloaded = $false
    $curl = Get-Command curl.exe -ErrorAction SilentlyContinue
    if ($curl) {
        & $curl.Source -fL --retry 3 --connect-timeout 20 -o $archive $asset.url
        if ($LASTEXITCODE -eq 0 -and (Test-Path $archive)) { $downloaded = $true }
    }
    if (-not $downloaded) {
        try { Invoke-WebRequest -Uri $asset.url -OutFile $archive -UseBasicParsing -TimeoutSec 900; $downloaded = $true }
        catch { Write-Error "shader-toolchain: 下载失败：$($_.Exception.Message)"; exit 2 }
    }
}
$archiveHash = (Get-FileHash $archive -Algorithm SHA256).Hash
if ($archiveHash -ne $asset.archiveSha256) {
    Remove-Item $archive -ErrorAction SilentlyContinue
    Write-Error "shader-toolchain: archive sha256 不符（期望 $($asset.archiveSha256)，实际 $archiveHash）；已删除以便重试"
    exit 3
}

$extractDir = Join-Path $CacheDir "extract-$Version"
Remove-Item -Recurse -Force $extractDir -ErrorAction SilentlyContinue
$archivePath = Join-Path $workDir ($asset.url.Split('/')[-1])
if ($asset.kind -eq 'zip') {
    Expand-Archive -Path $archivePath -DestinationPath $extractDir -Force
} else {
    New-Item -ItemType Directory -Force -Path $extractDir | Out-Null
    & tar -xzf $archivePath -C $extractDir
    if ($LASTEXITCODE -ne 0) { Write-Error 'shader-toolchain: tar 解包失败'; exit 4 }
}
$extractedSlangc = Get-ChildItem $extractDir -Recurse -File | Where-Object { $_.Name -eq (Split-Path $asset.slangc -Leaf) } | Select-Object -First 1
if (-not $extractedSlangc) { Write-Error 'shader-toolchain: 解包后找不到 slangc'; exit 4 }
$slangcHash = (Get-FileHash $extractedSlangc.FullName -Algorithm SHA256).Hash
if ($slangcHash -ne $asset.slangcSha256) {
    Write-Error "shader-toolchain: slangc sha256 不符（期望 $($asset.slangcSha256)，实际 $slangcHash）"
    exit 3
}
Remove-Item -Recurse -Force $installDir -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force -Path $installDir | Out-Null
$sourceRoot = Split-Path -Parent (Split-Path -Parent $extractedSlangc.FullName)
Get-ChildItem $sourceRoot -Force | ForEach-Object { Copy-Item $_.FullName -Destination $installDir -Recurse -Force }
Remove-Item -Recurse -Force $extractDir -ErrorAction SilentlyContinue
$finalSlangc = Join-Path $installDir $asset.slangc
if (-not (Test-Path $finalSlangc)) { Write-Error "shader-toolchain: 安装失败，缺少 $finalSlangc"; exit 4 }
Write-Output $finalSlangc


