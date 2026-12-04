param(
    [switch]$SkipBuild,
    [switch]$NoMerge,
    [int]$WarmupS = 2,
    [int]$DurationS = 10,
    [int]$IdleDurationS = 10,
    [int]$Runs = 2,
    [int]$TimeoutS = 900,
    [int]$RefreshHz = 0
)

$ErrorActionPreference = 'Stop'

$Root = Split-Path -Parent (Split-Path -Parent $PSCommandPath)
Set-Location $Root

function Fail([int]$Code, [string]$Message) {
    Write-Host "perf-baseline-windows: FAIL $Message" -ForegroundColor Red
    exit $Code
}

function Placeholder([string]$Path) {
    $Full = (Resolve-Path -ErrorAction SilentlyContinue $Path)
    if (-not $Full) { $Full = $Path }
    $Text = [string]$Full
    $Normalized = $Text.Replace('\', '/')
    $RootNormalized = $Root.Replace('\', '/')
    if ($Normalized.StartsWith($RootNormalized)) {
        return '<repo>' + $Normalized.Substring($RootNormalized.Length)
    }
    return $Normalized
}

if (-not (Get-Command git -ErrorAction SilentlyContinue)) { Fail 2 'missing required tool: git' }
if (-not $SkipBuild -and -not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    if ($env:CARGO_BIN) { $env:PATH = $env:CARGO_BIN + ';' + $env:PATH }
    if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) { Fail 2 'cargo not found in PATH; set CARGO_BIN to the cargo bin directory' }
}

$GitHead = (& git rev-parse HEAD).Trim()
$GitBranch = (& git branch --show-current).Trim()
$GitDirty = ((& git status --porcelain).Length -gt 0)
$Rustc = if (Get-Command rustc -ErrorAction SilentlyContinue) { (& rustc -V).Trim() } else { 'unavailable' }
$Cargo = if (Get-Command cargo -ErrorAction SilentlyContinue) { (& cargo -V).Trim() } else { 'unavailable' }
$Stamp = (Get-Date).ToUniversalTime().ToString('yyyyMMddTHHmmssZ')
$Sha8 = $GitHead.Substring(0, 8)
$RunDir = Join-Path $Root ("target/perf-baseline/{0}-{1}" -f $Stamp, $Sha8)
$FragmentDir = Join-Path $Root 'target/perf-baseline/fragments'
New-Item -ItemType Directory -Force -Path $RunDir | Out-Null
New-Item -ItemType Directory -Force -Path $FragmentDir | Out-Null
$LatestDir = Join-Path $Root 'target/perf-baseline/windows'
New-Item -ItemType Directory -Force -Path $LatestDir | Out-Null
Set-Content -Path (Join-Path $LatestDir 'latest.txt') -Value (Placeholder $RunDir)

$Log = Join-Path $RunDir 'run.log'
"perf-baseline-windows $(Get-Date -Format o) head=$GitHead branch=$GitBranch dirty=$GitDirty" | Out-File -FilePath $Log -Encoding utf8

$CargoProfile = 'release'
if (-not $SkipBuild) {
    Write-Host 'perf-baseline-windows: cargo build (release)'
    cargo build -p ui_core --example demo --features perf-probe --release *>> $Log
    if ($LASTEXITCODE -ne 0) {
        Write-Host 'perf-baseline-windows: release build failed, falling back to debug (representative=false)'
        "release build failed; falling back to debug" | Out-File -FilePath $Log -Append -Encoding utf8
        $CargoProfile = 'debug'
        cargo build -p ui_core --example demo --features perf-probe *>> $Log
        if ($LASTEXITCODE -ne 0) { Fail 1 'debug build failed' }
    }
}
$Exe = Join-Path $Root ("target/{0}/examples/demo.exe" -f $CargoProfile)
if (-not (Test-Path $Exe)) { Fail 1 "missing example binary: $Exe" }

$AllVideo = @(Get-CimInstance Win32_VideoController)
$PhysicalGpu = @($AllVideo | Where-Object { $_.Name -notmatch 'Virtual|GameViewer|Basic|Remote|Idd|Meta' })
$PhysicalGpuName = if ($PhysicalGpu.Count -gt 0) { $PhysicalGpu[0].Name } else { if ($AllVideo.Count -gt 0) { $AllVideo[0].Name } else { 'unknown' } }
$DisplayVc = $AllVideo | Where-Object { $_.CurrentHorizontalResolution -and $_.CurrentHorizontalResolution -gt 0 } | Select-Object -First 1
$WmiRefresh = @($AllVideo | ForEach-Object { $_.CurrentRefreshRate } | Where-Object { $_ -and $_ -gt 0 })
$WmiRefreshHz = if ($WmiRefresh.Count -gt 0) { [int](($WmiRefresh | Measure-Object -Maximum).Maximum) } else { 0 }
$CpuName = (Get-CimInstance Win32_Processor | Select-Object -First 1).Name.Trim()
$OsCaption = ((Get-CimInstance Win32_OperatingSystem).Caption + ' ' + (Get-CimInstance Win32_OperatingSystem).Version).Trim()

function Invoke-Demo([string]$Scenario, [string]$JsonPath, [string]$StdoutPath, [string]$StderrPath, [int]$DurationOverride) {
    $DemoArgs = @(
        '--perf-baseline', '--scenario', $Scenario,
        '--warmup-s', "$WarmupS", '--duration-s', "$DurationOverride",
        '--refresh-hz', "$script:RefreshHz", '--out', $JsonPath
    )
    $Watch = [System.Diagnostics.Stopwatch]::StartNew()
    $Proc = Start-Process -FilePath $Exe -ArgumentList $DemoArgs -PassThru -RedirectStandardOutput $StdoutPath -RedirectStandardError $StderrPath -NoNewWindow
    if (-not $Proc.WaitForExit($TimeoutS * 1000)) {
        $Proc.Kill()
        $Proc.WaitForExit()
        Fail 124 "scenario $Scenario timed out after ${TimeoutS}s"
    }
    $Watch.Stop()
    if ($Proc.ExitCode -ne 0) { Fail 1 ("scenario {0} exit={1} stderr={2}" -f $Scenario, $Proc.ExitCode, (Get-Content $StderrPath -Tail 5 -ErrorAction SilentlyContinue)) }
    if (-not (Test-Path $JsonPath)) { Fail 1 "scenario $Scenario produced no JSON" }
    return $Watch.Elapsed.TotalSeconds
}

function Read-Json([string]$Path) { return Get-Content $Path -Raw | ConvertFrom-Json }

function Get-GpuMemory([int]$ProcessId) {
    $Result = [pscustomobject]@{ dedicated = $null; shared = $null; total = $null; reason = $null }
    try {
        $Dedicated = Get-Counter -Counter ("\GPU Process Memory(pid_{0}*)\Dedicated Usage" -f $ProcessId) -MaxSamples 1 -ErrorAction Stop
        $Result.dedicated = [int64](($Dedicated.CounterSamples | Measure-Object -Property CookedValue -Sum).Sum)
        $Shared = Get-Counter -Counter ("\GPU Process Memory(pid_{0}*)\Shared Usage" -f $ProcessId) -MaxSamples 1 -ErrorAction Stop
        $Result.shared = [int64](($Shared.CounterSamples | Measure-Object -Property CookedValue -Sum).Sum)
        $Result.total = $Result.dedicated + $Result.shared
    } catch {
        $Result.reason = "Get-Counter GPU Process Memory failed: $($_.Exception.Message)"
    }
    return $Result
}

function Sample-Idle([string]$JsonPath, [string]$StdoutPath, [string]$StderrPath) {
    $DemoArgs = @(
        '--perf-baseline', '--scenario', 'idle',
        '--warmup-s', "$WarmupS", '--duration-s', "$IdleDurationS",
        '--refresh-hz', "$script:RefreshHz", '--out', $JsonPath
    )
    $Proc = Start-Process -FilePath $Exe -ArgumentList $DemoArgs -PassThru -RedirectStandardOutput $StdoutPath -RedirectStandardError $StderrPath -NoNewWindow
    $Watch = [System.Diagnostics.Stopwatch]::StartNew()
    $Deadline = (Get-Date).AddSeconds($TimeoutS)
    $CsvPath = Join-Path $RunDir 'idle.samples.csv'
    't_s,cpu_s,rss_bytes,gpu_dedicated_bytes,gpu_shared_bytes,gpu_total_bytes' | Out-File -FilePath $CsvPath -Encoding utf8
    $Samples = [System.Collections.Generic.List[object]]::new()
    $Gpu = [pscustomobject]@{ dedicated = $null; shared = $null; total = $null; reason = 'not sampled yet' }
    $GpuSource = 'windows: Get-Counter GPU Process Memory(pid_<pid>*)\Dedicated Usage + Shared Usage summed over instances'
    while (-not $Proc.HasExited) {
        if ((Get-Date) -gt $Deadline) {
            $Proc.Kill()
            $Proc.WaitForExit()
            Fail 124 "idle probe timed out after ${TimeoutS}s"
        }
        $Now = $Watch.Elapsed.TotalSeconds
        try {
            $Process = Get-Process -Id $Proc.Id -ErrorAction Stop
            $CpuSeconds = $Process.TotalProcessorTime.TotalSeconds
            $Rss = [int64]$Process.WorkingSet64
            if ($Samples.Count % 4 -eq 0) { $Gpu = Get-GpuMemory $Proc.Id }
            $Samples.Add([pscustomobject]@{ t = $Now; cpu = $CpuSeconds; rss = $Rss; gpu = $Gpu })
            ('{0},{1},{2},{3},{4},{5}' -f $Now, $CpuSeconds, $Rss, $Gpu.dedicated, $Gpu.shared, $Gpu.total) | Out-File -FilePath $CsvPath -Append -Encoding utf8
        } catch { }
        Start-Sleep -Milliseconds 150
    }
    $Watch.Stop()
    $Lifetime = $Watch.Elapsed.TotalSeconds
    if ($Proc.ExitCode -ne 0) { Fail 1 "idle probe exit=$($Proc.ExitCode)" }
    $Json = Read-Json $JsonPath
    $Idle = $Json.scenarios.idle
    $WindowStart = [math]::Max(0.0, $Lifetime - $IdleDurationS)
    $WindowSamples = @($Samples | Where-Object { $_.t -ge $WindowStart })
    $CpuDelta = $null; $CpuPct = $null; $RssMax = $null
    if ($WindowSamples.Count -ge 2) {
        $First = $WindowSamples[0]; $Last = $WindowSamples[-1]
        $Span = $Last.t - $First.t
        if ($Span -gt 0) {
            $CpuDelta = $Last.cpu - $First.cpu
            $CpuPct = 100.0 * $CpuDelta / $Span
        }
        $RssMax = ($WindowSamples | ForEach-Object { $_.rss } | Measure-Object -Maximum).Maximum
    }
    $GpuWindow = @($WindowSamples | Where-Object { $null -ne $_.gpu.dedicated })
    $GpuDedicated = $null; $GpuShared = $null; $GpuTotal = $null
    if ($GpuWindow.Count -gt 0) {
        $GpuDedicated = [int64](($GpuWindow | ForEach-Object { $_.gpu.dedicated } | Measure-Object -Maximum).Maximum)
        $GpuShared = [int64](($GpuWindow | ForEach-Object { $_.gpu.shared } | Measure-Object -Maximum).Maximum)
        $GpuTotal = [int64](($GpuWindow | ForEach-Object { $_.gpu.total } | Measure-Object -Maximum).Maximum)
    } else {
        $GpuReason = if ($Gpu.reason) { $Gpu.reason } else { 'GPU Process Memory counter returned no instances for the demo process' }
        $GpuSource = "windows: gpu memory unavailable: $GpuReason"
    }
    return [pscustomobject]@{
        wall_s = [math]::Round($Lifetime, 3)
        duration_s = $IdleDurationS
        warmup_s = $WarmupS
        window_s = [math]::Round($Lifetime - $WindowStart, 3)
        process_cpu_ns = if ($null -ne $CpuDelta) { [int64]($CpuDelta * 1e9) } else { $null }
        process_cpu_pct = if ($null -ne $CpuPct) { [math]::Round($CpuPct, 4) } else { $null }
        process_rss_bytes = if ($null -ne $RssMax) { [int64]$RssMax } else { $null }
        gpu_dedicated_bytes = $GpuDedicated
        gpu_shared_bytes = $GpuShared
        gpu_total_bytes = $GpuTotal
        gpu_memory_source = $GpuSource
        wakeups_per_s = $null
        wakeups_source = 'windows: no unprivileged per-process wakeup counter (ETW/logman requires admin); in-process idle frames/hooks/deferrals are the wake-activity evidence'
        frames_committed = [int64]$Idle.frames_committed
        frame_hook_invocations = [int64]$Idle.frame_hook_invocations
        frame_budget_deferrals = if ($Idle.PSObject.Properties.Name -contains 'frame_budget_deferrals') { [int64]$Idle.frame_budget_deferrals } else { $null }
        ticker_armed = [bool]$Idle.ticker_armed
        raw_json = Placeholder $JsonPath
        raw_samples = Placeholder $CsvPath
    }
}

$PreflightJson = Join-Path $RunDir 'preflight.json'
if ($RefreshHz -le 0) {
    $PreflightRefresh = if ($WmiRefreshHz -gt 0) { $WmiRefreshHz } else { 60 }
    $script:RefreshHz = $PreflightRefresh
    $null = Invoke-Demo 'startup' $PreflightJson (Join-Path $RunDir 'preflight.stdout.log') (Join-Path $RunDir 'preflight.stderr.log') 1
    $Measured = (Read-Json $PreflightJson).measured_refresh_hz
    if ($null -ne $Measured -and $Measured -gt 0 -and [math]::Abs($Measured - $PreflightRefresh) -ge 0.5) {
        $script:RefreshHz = [int][math]::Round($Measured)
    }
}
$script:RefreshHz = [int]$script:RefreshHz
$RefreshSource = "engine measured_refresh_hz via preflight startup run (WMI CurrentRefreshRate=$WmiRefreshHz, measured=$Measured, used=$script:RefreshHz)"

$RunInfos = [System.Collections.Generic.List[object]]::new()
for ($Index = 1; $Index -le $Runs; $Index++) {
    Write-Host "perf-baseline-windows: run $Index/$Runs --scenario all (warmup=${WarmupS}s duration=${DurationS}s refresh=${script:RefreshHz}Hz)"
    $Stdout = Join-Path $RunDir ("all-{0}.stdout.log" -f $Index)
    $Stderr = Join-Path $RunDir ("all-{0}.stderr.log" -f $Index)
    $AllJson = Join-Path $RunDir ("all-{0}.json" -f $Index)
    $Wall = Invoke-Demo 'all' $AllJson $Stdout $Stderr $DurationS
    $Data = Read-Json $AllJson
    $AdapterLine = @(Get-Content $Stdout -ErrorAction SilentlyContinue; Get-Content $Stderr -ErrorAction SilentlyContinue) | Where-Object { $_ -match 'kytrix:.*adapter=' } | Select-Object -First 1
    $Backend = 'unknown'; $Adapter = $null
    if ($AdapterLine -match 'kytrix:\s*(\w+)\s+adapter="([^"]+)"') { $Backend = $Matches[1]; $Adapter = $Matches[2] }
    $RunInfos.Add([pscustomobject]@{
        index = $Index; wall_s = [math]::Round($Wall, 3); backend = $Backend; adapter = $Adapter
        raw_json = Placeholder $AllJson; data = $Data
    })
    $Animation = $Data.scenarios.animation; $Scroll = $Data.scenarios.scroll
    Write-Host ("  run {0}: anim frames={1} p99={2:n2}ms drop={3:n2}% | scroll frames={4} p99={5:n2}ms drop={6:n2}%" -f `
        $Index, $Animation.frames, $Animation.frame_present_interval_ms.p99, ($Animation.drop_rate * 100), `
        $Scroll.frames, $Scroll.frame_present_interval_ms.p99, ($Scroll.drop_rate * 100))
}

$Primary = $RunInfos[0]
$Data = $Primary.data
$Adapter = if ($Primary.adapter) { $Primary.adapter } else { $PhysicalGpuName }
$Backend = $Primary.backend
$Features = @($Data.features)
$Stability = $null
if ($RunInfos.Count -ge 2) {
    $A = $RunInfos[0].data; $B = $RunInfos[1].data
    $DeltaPct = { param($First, $Second) if ($null -eq $First -or $null -eq $Second -or $First -eq 0) { return $null } return [math]::Round((($Second - $First) / $First) * 100.0, 4) }
    $Stability = [pscustomobject]@{
        runs = @($RunInfos | ForEach-Object {
            [pscustomobject]@{
                index = $_.index; wall_s = $_.wall_s
                startup_first_committed_ms = $_.data.scenarios.startup.first_committed_frame_ms
                animation_frames = $_.data.scenarios.animation.frames
                animation_interval_p99_ms = $_.data.scenarios.animation.frame_present_interval_ms.p99
                animation_drop_rate = $_.data.scenarios.animation.drop_rate
                scroll_frames = $_.data.scenarios.scroll.frames
                scroll_interval_p99_ms = $_.data.scenarios.scroll.frame_present_interval_ms.p99
                scroll_drop_rate = $_.data.scenarios.scroll.drop_rate
            }
        })
        animation_interval_p99_delta_pct = & $DeltaPct $A.scenarios.animation.frame_present_interval_ms.p99 $B.scenarios.animation.frame_present_interval_ms.p99
        scroll_interval_p99_delta_pct = & $DeltaPct $A.scenarios.scroll.frame_present_interval_ms.p99 $B.scenarios.scroll.frame_present_interval_ms.p99
        animation_frames_delta_pct = & $DeltaPct $A.scenarios.animation.frames $B.scenarios.animation.frames
        scroll_frames_delta_pct = & $DeltaPct $A.scenarios.scroll.frames $B.scenarios.scroll.frames
        notes = 'two consecutive release runs on the same machine; >10% deviation is recorded as environment noise in .docs/exec/tasks/M0-01b.md'
    }
}

Write-Host "perf-baseline-windows: idle probe (warmup=${WarmupS}s duration=${IdleDurationS}s)"
$IdleProbe = Sample-Idle (Join-Path $RunDir 'idle.json') (Join-Path $RunDir 'idle.stdout.log') (Join-Path $RunDir 'idle.stderr.log')

$Display = [pscustomobject]@{
    width = if ($DisplayVc) { [int]$DisplayVc.CurrentHorizontalResolution } else { $null }
    height = if ($DisplayVc) { [int]$DisplayVc.CurrentVerticalResolution } else { $null }
    refresh_hz = $script:RefreshHz
    source = $RefreshSource
}
$HostLabel = if ($env:PERF_BASELINE_HOST) { $env:PERF_BASELINE_HOST } else { 'windows-dev' }
$Machine = [pscustomobject]@{
    host = $HostLabel; cpu = $CpuName; gpu = $Adapter; os = $OsCaption
    backend = $Backend; display = $Display
}

$Fragment = [pscustomobject]@{
    schema_version = 1
    platform = 'windows'
    status = 'ok'
    captured_at = (Get-Date).ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ')
    git_head = $GitHead
    git_branch = $GitBranch
    git_dirty = [bool]$GitDirty
    rustc = $Rustc
    cargo = $Cargo
    cargo_profile = $CargoProfile
    representative = $false
    representative_reason = 'Windows RTX 5080 desktop is above the PLAN section 7 mid-range reference hardware; use only for same-machine relative baselines (open-decisions OD-2)'
    features = $Features
    machine = $Machine
    run = [pscustomobject]@{
        command = "<repo>/target/$CargoProfile/examples/demo --perf-baseline --scenario all --warmup-s $WarmupS --duration-s $DurationS --refresh-hz $($script:RefreshHz) --out <repo>/target/perf-baseline/<stamp>-<sha>/all-N.json"
        scenario = 'all'; warmup_s = $WarmupS; duration_s = $DurationS; wall_s = $Primary.wall_s
        raw_json = $Primary.raw_json; generated_at = $Data.generated_at
        requested_refresh_hz = $Data.requested_refresh_hz
        measured_refresh_hz = $Data.measured_refresh_hz
        refresh_source = $RefreshSource
        warnings = @($Data.warnings); profile = $Data.profile
        features = @($Data.features)
        scenarios = $Data.scenarios
        sources = $Data.sources
    }
    stability = $Stability
    idle_probe = $IdleProbe
    memory = [pscustomobject]@{
        process_rss_bytes = $IdleProbe.process_rss_bytes
        gpu_dedicated_bytes = $IdleProbe.gpu_dedicated_bytes
        gpu_shared_bytes = $IdleProbe.gpu_shared_bytes
        gpu_total_bytes = $IdleProbe.gpu_total_bytes
        gpu_memory_source = $IdleProbe.gpu_memory_source
    }
    sources = [pscustomobject]@{
        frame_ms = 'perf-probe FrameProfile.total_ns (cpu), gpu_ns (gpu), FramePresentation.presented_at intervals'
        draw_calls = 'perf-probe FrameProfile.draw_calls'
        drop_rate = 'dropped present intervals / (presented_frames - 1), interval > 1.5x requested refresh period'
        idle_cpu = 'external: Get-Process TotalProcessorTime delta over the last duration_s seconds of a dedicated idle run; raw samples in idle_probe.raw_samples'
        wakeups = 'unavailable: no unprivileged per-process wakeup counter; idle_probe frame/hook/deferral counters are in-process evidence'
        gpu_memory = $IdleProbe.gpu_memory_source
        startup = 'in-process: main entry to first committed frame observation (demo JSON startup section)'
        display_refresh = 'requested refresh = engine measured_refresh_hz rounded via a preflight startup run; WMI value recorded in machine.display.source'
    }
    limitations = @(
        'non-reference hardware: Windows RTX 5080/4K vs PLAN section 7 mid-range reference machines (open-decisions OD-2)',
        'perf-probe instrumentation is enabled; absolute numbers are comparable only across runs of the same build/features (OD-1)',
        'per-process wakeups unavailable without privileged ETW; idle frame/hook/deferral counters are in-process evidence only',
        'host/paths are sanitized placeholders (windows-dev, <repo>/...) so the committed baseline carries no usernames'
    )
}

$FragmentPath = Join-Path $RunDir 'fragment.json'
$Fragment | ConvertTo-Json -Depth 32 | Out-File -FilePath $FragmentPath -Encoding utf8
$FragmentJson = $Fragment | ConvertTo-Json -Depth 32
$FragmentJson | Out-File -FilePath (Join-Path $FragmentDir 'windows.json') -Encoding utf8
"fragment=$(Placeholder $FragmentPath)" | Out-File -FilePath $Log -Append -Encoding utf8
Write-Host "PERF_BASELINE_FRAGMENT_BEGIN"
$FragmentJson
Write-Host "PERF_BASELINE_FRAGMENT_END"
Write-Host "perf-baseline-windows: wrote $(Placeholder $FragmentPath) (profile=$CargoProfile)"
if (-not $NoMerge) {
    & (Join-Path $Root 'tools/perf-baseline-merge.ps1') -FragmentsDir $FragmentDir
    if ($LASTEXITCODE -ne 0) { Fail 1 'merge failed' }
}
exit 0
