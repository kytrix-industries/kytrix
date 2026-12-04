param(
    [string]$FragmentsDir = '',
    [string]$Out = '',
    [string]$MergeHost = ''
)

$ErrorActionPreference = 'Stop'
$Root = Split-Path -Parent (Split-Path -Parent $PSCommandPath)
if (-not $FragmentsDir) { $FragmentsDir = Join-Path $Root 'target/perf-baseline/fragments' }
if (-not $Out) { $Out = Join-Path $Root '.review/perf-baseline.json' }
if (-not $MergeHost) { $MergeHost = if ($env:PERF_BASELINE_HOST) { $env:PERF_BASELINE_HOST } else { 'merge-host' } }

function Fail([int]$Code, [string]$Message) {
    Write-Host "perf-baseline-merge: FAIL $Message" -ForegroundColor Red
    exit $Code
}

function Test-StrictSchemaVersion($Value) {
    if ($null -eq $Value) { return $false }
    if (-not ($Value -is [int] -or $Value -is [long])) { return $false }
    return ([int64]$Value -eq 1)
}

function Test-Privacy([string]$Text, [string]$Source) {
    $Violations = @()
    foreach ($Pattern in @('[A-Za-z]:\\', '/home/', '/Users/')) {
        if ($Text -match $Pattern) {
            $Index = $Text.IndexOf([regex]::Match($Text, $Pattern).Value, [System.StringComparison]::Ordinal)
            $Start = [math]::Max(0, $Index - 60)
            $Length = [math]::Min(160, $Text.Length - $Start)
            $Violations += ("{0} @ {1}" -f $Pattern, ($Text.Substring($Start, $Length) -replace '\s+', ' '))
        }
    }
    if ($Violations.Count -gt 0) {
        Fail 2 ("privacy scan rejected {0}: contains {1}" -f $Source, ($Violations -join ', '))
    }
}

$SchemaVersion = 1
$AllowedPlatforms = @('windows', 'linux', 'macos')
$StaleDays = 30
$MergeWarnings = [System.Collections.Generic.List[string]]::new()
$BaseLimitations = @(
    'reference hardware gap: the captured machines (Windows RTX 5080 desktop, macOS Intel Iris Plus integrated GPU, Ubuntu VMware virtual GPU) are not PLAN section 7 mid-range reference hardware (open-decisions OD-2/OD-3)',
    'Linux numbers come from a VMware VM with virtual GPU (llvmpipe), 2 vCPU and 5.3GB RAM: only relative regressions on the same VM are meaningful (OD-3)',
    'perf-probe instrumentation is enabled in every baseline run; absolute values are only comparable across runs of the same build profile and feature set (open-decisions OD-1); gates must re-capture after M2-06 permanent metrics land',
    'cargo_profile/representative are recorded per platform and must not be compared across profiles',
    'drop_rate and interval p99 are sensitive to discrete vsync misses; platform stability fields record the same-machine spread, do not use a single run as a hard threshold',
    'host names and filesystem paths are sanitized placeholders (windows-dev/macos-dev/linux-dev, <repo>/...) so the committed baseline carries no usernames'
)

if (-not (Test-Path $FragmentsDir)) { Fail 2 "fragments dir not found: $FragmentsDir" }
$FragmentFiles = @(Get-ChildItem $FragmentsDir -Filter '*.json' -File | Sort-Object Name)
if ($FragmentFiles.Count -eq 0) { Fail 2 "no fragment JSON files in $FragmentsDir" }

$Platforms = [ordered]@{}
$PlatformSources = @{}
foreach ($File in $FragmentFiles) {
    $Text = Get-Content $File.FullName -Raw
    Test-Privacy $Text $File.FullName
    try {
        $Fragment = $Text | ConvertFrom-Json -ErrorAction Stop
    } catch {
        Fail 2 "fragment is not valid JSON: $($File.FullName): $($_.Exception.Message)"
    }
    if (-not (Test-StrictSchemaVersion $Fragment.schema_version)) {
        Fail 2 ("fragment schema_version must be the integer 1 (got type={0} value={1}): {2}" -f $Fragment.schema_version.GetType().Name, $Fragment.schema_version, $File.FullName)
    }
    $Platform = [string]$Fragment.platform
    if ($AllowedPlatforms -notcontains $Platform) {
        Fail 2 "fragment has unknown platform '$Platform': $($File.FullName)"
    }
    if (-not $Fragment.captured_at) { Fail 2 "fragment missing captured_at: $($File.FullName)" }
    if (-not $Fragment.git_head) { Fail 2 "fragment missing git_head: $($File.FullName)" }
    $Status = if ($Fragment.status) { [string]$Fragment.status } else { 'ok' }
    if ($Status -notin @('ok', 'blocked')) { Fail 2 "fragment has invalid status '$Status': $($File.FullName)" }
    if ($Status -eq 'blocked' -and -not $Fragment.reason) { Fail 2 "blocked fragment missing reason: $($File.FullName)" }
    if ($Platforms.Contains($Platform)) {
        $MergeWarnings.Add("duplicate platform fragment '$Platform': $(Split-Path -Leaf $PlatformSources[$Platform]) replaced by $($File.Name)")
    }
    $Platforms[$Platform] = $Fragment
    $PlatformSources[$Platform] = $File.FullName
    Write-Host ("perf-baseline-merge: accepted {0} [{1}] {2}" -f $Platform, $Status, $File.Name)
}

$Existing = $null
if (Test-Path $Out) {
    $ExistingText = Get-Content $Out -Raw
    Test-Privacy $ExistingText $Out
    try {
        $Existing = $ExistingText | ConvertFrom-Json -ErrorAction Stop
    } catch {
        Fail 2 "existing baseline file is not valid JSON: $Out"
    }
    if (-not (Test-StrictSchemaVersion $Existing.schema_version)) {
        Fail 2 "existing baseline schema_version must be the integer 1: $Out"
    }
    if ($Existing.platforms) {
        foreach ($Property in $Existing.platforms.PSObject.Properties) {
            if ($AllowedPlatforms -notcontains $Property.Name) { Fail 2 "existing baseline has unknown platform '$($Property.Name)'" }
            if (-not $Platforms.Contains($Property.Name)) {
                $Platforms[$Property.Name] = $Property.Value
                $MergeWarnings.Add("existing node for '$($Property.Name)' carried over (no fresh fragment in this merge)")
            }
        }
    }
}
$Missing = @($AllowedPlatforms | Where-Object { -not $Platforms.Contains($_) })
if ($Missing.Count -gt 0) {
    $MergeWarnings.Add("missing platform node(s): $($Missing -join ', ')")
}

$OrderedPlatforms = [ordered]@{}
foreach ($Name in $AllowedPlatforms) {
    if ($Platforms.Contains($Name)) { $OrderedPlatforms[$Name] = $Platforms[$Name] }
}
if ($OrderedPlatforms.Count -eq 0) { Fail 2 'no accepted platform fragments' }

foreach ($Name in $OrderedPlatforms.Keys) {
    $Node = $OrderedPlatforms[$Name]
    if ($Node.captured_at) {
        try {
            $Captured = [datetimeoffset]::Parse([string]$Node.captured_at)
            if (([datetimeoffset]::UtcNow - $Captured).TotalDays -gt $StaleDays) {
                $MergeWarnings.Add("stale node for '$Name': captured_at=$($Node.captured_at) is older than $StaleDays days")
            }
        } catch {
            $MergeWarnings.Add("node '$Name' has an unparseable captured_at: $($Node.captured_at)")
        }
    }
}

$Heads = @($OrderedPlatforms.Values | ForEach-Object { $_.git_head } | Where-Object { $_ } | Select-Object -Unique)
$Branches = @($OrderedPlatforms.Values | ForEach-Object { $_.git_branch } | Where-Object { $_ } | Select-Object -Unique)
$GitHead = if ($Heads.Count -eq 1) { $Heads[0] } else { $MergeWarnings.Add("platforms disagree on git_head: $($Heads -join ', ')"); $null }
$GitBranch = if ($Branches.Count -eq 1) { $Branches[0] } else { $MergeWarnings.Add("platforms disagree on git_branch: $($Branches -join ', ')"); $null }
$AnyDirty = @($OrderedPlatforms.Values | Where-Object { $_.git_dirty -eq $true }).Count -gt 0
$Features = @($OrderedPlatforms.Values | ForEach-Object { @($_.features) } | Where-Object { $_ } | Select-Object -Unique)

$SchemaNotes = @(
    'this file is the aggregated performance baseline consumed by later gates (M7). Actual structure: schema_version/generated_at/git_head/git_branch/git_dirty/features/merge_machine/platforms/sources/limitations/schema_notes/merge_warnings',
    'merge_machine is the fingerprint of the machine that ran the merge (not a captured platform); captured platform fingerprints live in platforms.<os>.machine',
    'per platform: platforms.<windows|linux|macos> carries status (ok|blocked), captured_at, git_head/git_branch/git_dirty, rustc/cargo/cargo_profile, representative+representative_reason, features, machine{host,cpu,gpu,os,backend,display{width,height,refresh_hz,source}}, run{command,raw_json,wall_s,requested_refresh_hz,measured_refresh_hz,refresh_source,warnings,profile,features,launch_method,scenarios,sources}, stability, idle_probe, memory, sources, limitations',
    'scenario metrics are read from platforms.<platform>.run.scenarios.<startup|static|text|animation|scroll|idle>; per-frame metric blocks are frame_cpu_ms/frame_gpu_ms/frame_present_interval_ms/draw_calls with p50/p95/p99/max, cadence is dropped_frames/drop_rate/expected_frames (null when drives_frames=false)',
    'idle_probe is the external idle window: process_cpu_pct/rss bytes, wakeups_per_s+wakeups_source, frames_committed/frame_hook_invocations (+legacy optional frame_budget_deferrals when present), raw_samples path',
    'GPU memory: memory.gpu_dedicated_bytes/gpu_shared_bytes/gpu_total_bytes when measurable (Windows GPU Process Memory counters), null with memory.gpu_memory_source otherwise',
    'stability.runs lists each captured run with wall_s and animation/scroll interval p99/drop; delta fields compare run 1 vs run 2 on the same machine',
    'paths use the <repo> placeholder and machine.host uses windows-dev/macos-dev/linux-dev placeholders; no usernames or absolute paths are stored',
    'blocked platforms expose status="blocked", reason, attempts, representative_reason, and (when available) partial evidence; consumers must skip their scenario metrics'
)
$GeneratedAt = (Get-Date).ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ')
$Report = [ordered]@{
    schema_version = $SchemaVersion
    generated_at = $GeneratedAt
    git_head = $GitHead
    git_branch = $GitBranch
    git_dirty = $AnyDirty
    features = $Features
    merge_machine = [ordered]@{
        host = $MergeHost
        cpu = (Get-CimInstance Win32_Processor | Select-Object -First 1).Name
        os = ((Get-CimInstance Win32_OperatingSystem).Caption + ' ' + (Get-CimInstance Win32_OperatingSystem).Version)
    }
    platforms = $OrderedPlatforms
    sources = [ordered]@{
        frame_ms = 'platform run.scenarios: frame_cpu_ms = perf-probe FrameProfile.total_ns, frame_gpu_ms = FrameProfile.gpu_ns, frame_present_interval_ms = FramePresentation.presented_at intervals'
        draw_calls = 'platform run.scenarios: draw_calls = perf-probe FrameProfile.draw_calls'
        drop_rate = 'drop_rate = dropped_frames / (presented_frames - 1); an interval counts as dropped when > 1.5x requested refresh period'
        startup = 'platform run.scenarios.startup: first_committed_frame_ms / first_presented_frame_ms / waited_ms / timeout / checks, see platform run.sources.startup'
        idle_cpu = 'platform idle_probe: external process CPU delta over the dedicated idle measurement window; platform-specific source in idle_probe.wakeups_source/raw_samples'
        wakeups = 'platform idle_probe.wakeups_source: per-process wakeups; null means unavailable without privileges or on that platform'
        gpu_memory = 'platform memory.gpu_memory_source: per-process dedicated/shared/total GPU memory or null with the reason'
        display_refresh = 'platform machine.display.source + run.requested_refresh_hz/measured_refresh_hz: requested value is the engine-measured refresh rounded by a preflight run, not the raw EDID WMI value'
    }
    schema_notes = $SchemaNotes
    merge_warnings = @($MergeWarnings)
    limitations = @($BaseLimitations + @($OrderedPlatforms.Values | ForEach-Object { foreach ($Line in @($_.limitations)) { if ($Line) { $Line } } }))
}

$Json = $Report | ConvertTo-Json -Depth 40
Test-Privacy $Json 'merged report'
$OutParent = Split-Path -Parent $Out
if ($OutParent) { New-Item -ItemType Directory -Force -Path $OutParent | Out-Null }
$TempPath = "$Out.tmp"
$Json | Out-File -FilePath $TempPath -Encoding utf8
try {
    $Check = Get-Content $TempPath -Raw | ConvertFrom-Json -ErrorAction Stop
} catch {
    Remove-Item -Force $TempPath -ErrorAction SilentlyContinue
    Fail 3 "written baseline file failed to re-parse: $Out"
}
if (-not (Test-StrictSchemaVersion $Check.schema_version)) {
    Remove-Item -Force $TempPath -ErrorAction SilentlyContinue
    Fail 3 'written baseline file has an invalid schema_version'
}
Move-Item -Force -Path $TempPath -Destination $Out
if ($MergeWarnings.Count -gt 0) {
    foreach ($Warning in $MergeWarnings) { Write-Host "perf-baseline-merge: WARN $Warning" -ForegroundColor Yellow }
}
Write-Host ("perf-baseline-merge: wrote {0} platforms=[{1}] schema_version={2} warnings={3}" -f $Out, (($OrderedPlatforms.Keys) -join ', '), $Check.schema_version, $MergeWarnings.Count)
exit 0
