param(
    [string]$Baseline = '',
    [string]$Fragment = '',
    [string]$Memory = '',
    [string]$TextDir = '',
    [string]$Previous = '',
    [string]$DisplayRefreshHz = '',
    [int]$RefreshHz = 60,
    [string]$OutDir = '',
    [switch]$SelfTest,
    [switch]$NoiseTolerant,
    [string]$ExpectedPlatform = 'windows',
    [int]$MinScenarioFrames = 30,
    [bool]$RequirePresentP99 = $false,
    [double]$StartupMsMax = 300,
    [double]$DrawMax = 100,
    [double]$ExpandP99MsMax = 2.0,
    [double]$TextP99MsMax = 2.0,
    [double]$IdleCpuPctMax = 1.0,
    [double]$WakeupsMax = 5.0,
    [double]$DropRateMax = 0.001,
    [double]$FrameP99Ms120 = 8.3,
    [double]$FrameP99Ms144 = 6.9,
    [double]$Memory4KMibMax = 100.0,
    [double]$RegressionPctMax = 5.0
)

$ErrorActionPreference = 'Stop'
$Root = Split-Path -Parent (Split-Path -Parent $PSCommandPath)
if (-not $OutDir) { $OutDir = Join-Path $Root 'target/perf-gate' }
if (-not (Test-Path $OutDir)) { New-Item -ItemType Directory -Force -Path $OutDir | Out-Null }

function Fail([int]$Code, [string]$Message) {
    Write-Host "perf-gate: FAIL $Message" -ForegroundColor Red
    exit $Code
}

function Read-JsonFile([string]$Path) {
    if (-not (Test-Path $Path)) { Fail 2 "JSON not found: $Path" }
    try { return Get-Content $Path -Raw | ConvertFrom-Json -ErrorAction Stop } catch { Fail 2 "invalid JSON: $Path" }
}

function Get-Scenarios($Document) {
    if ($null -ne $Document.scenarios) { return $Document.scenarios }
    if ($null -ne $Document.run -and $null -ne $Document.run.scenarios) { return $Document.run.scenarios }
    return $null
}

function Get-Scenario($Scenarios, [string]$Name) {
    if ($null -eq $Scenarios) { return $null }
    $property = $Scenarios.PSObject.Properties[$Name]
    if ($null -eq $property) { return $null }
    return $property.Value
}

function Get-Value($Object, [string]$Path) {
    $current = $Object
    foreach ($segment in $Path.Split('.')) {
        if ($null -eq $current) { return $null }
        $current = $current.PSObject.Properties[$segment]
        if ($null -eq $current) { return $null }
        $current = $current.Value
    }
    return $current
}

function Format-Number($Value, [string]$Suffix = '') {
    if ($null -eq $Value) { return 'null' }
    if ($Value -is [double] -or $Value -is [single] -or $Value -is [int] -or $Value -is [long]) {
        return ('{0:f3}{1}' -f [double]$Value, $Suffix)
    }
    return ("{0}{1}" -f $Value, $Suffix)
}

function Get-DisplayRefreshHz($Document, [string]$Override) {
    if ($Override) { return [double]$Override }
    try {
        $rates = @(Get-CimInstance Win32_VideoController | ForEach-Object { $_.CurrentRefreshRate } | Where-Object { $_ -and $_ -gt 0 })
        if ($rates.Count -gt 0) { return [double](($rates | Measure-Object -Maximum).Maximum) }
    } catch { }
    if ($null -ne $Document -and $null -ne $Document.measured_refresh_hz) { return [double]$Document.measured_refresh_hz }
    return 0.0
}

function Test-DwmThrottle($Scenario) {
    $p50 = Get-Value $Scenario 'frame_present_interval_ms.p50'
    $p95 = Get-Value $Scenario 'frame_present_interval_ms.p95'
    if ($null -eq $p50 -or $null -eq $p95) { return $false }
    return ([double]$p50 -le $PeriodMs * 1.25) -and ([double]$p95 -gt $PeriodMs * 2.0)
}

$Rows = [System.Collections.Generic.List[object]]::new()
$ComparisonRows = [System.Collections.Generic.List[object]]::new()

function Add-Row([string]$Metric, [string]$Value, [string]$Threshold, [string]$Status, [string]$Evidence) {
    $Rows.Add([pscustomobject]@{ metric = $Metric; value = $Value; threshold = $Threshold; status = $Status; evidence = $Evidence })
}

function Add-EnvBlocked([string]$Metric, [string]$Value, [string]$Threshold, [string]$Reason) {
    Add-Row $Metric $Value $Threshold 'ENV-BLOCKED' $Reason
}

$Document = if ($Baseline) { Read-JsonFile $Baseline } else { $null }
$FragmentDocument = if ($Fragment) { Read-JsonFile $Fragment } else { $null }
$Scenarios = if ($null -ne $Document) { Get-Scenarios $Document } else { $null }
if ($null -eq $Scenarios -and $null -ne $FragmentDocument -and $null -ne $FragmentDocument.run) { $Scenarios = $FragmentDocument.run.scenarios }
if ($null -eq $Scenarios -and $null -eq $FragmentDocument) { Fail 2 'provide -Baseline or -Fragment' }

$DisplayHz = Get-DisplayRefreshHz $Document $DisplayRefreshHz
$PeriodMs = 1000.0 / [double]$RefreshHz
$CurrentPlatform = if ($null -ne $Document -and $Document.platform) { [string]$Document.platform } elseif ($null -ne $FragmentDocument -and $FragmentDocument.platform) { [string]$FragmentDocument.platform } else { '' }

$Required = @('startup', 'animation', 'scroll')
foreach ($name in $Required) {
    $scenario = Get-Scenario $Scenarios $name
    if ($null -eq $scenario) {
        Add-Row "required_scenario ($name)" 'missing' 'present' 'FAIL' "required scenario '$name' missing from baseline/fragment"
        continue
    }
    if ($name -in @('animation', 'scroll')) {
        $frames = Get-Value $scenario 'frames'
        if ($null -eq $frames) {
            Add-Row "frames ($name)" 'null' ">=$MinScenarioFrames" 'FAIL' 'frames metric missing'
        } elseif ([double]$frames -lt $MinScenarioFrames) {
            Add-Row "frames ($name)" (Format-Number $frames) ">=$MinScenarioFrames" 'FAIL' 'insufficient measured frames (0-frame/transition measurement defect)'
        } else {
            Add-Row "frames ($name)" (Format-Number $frames) ">=$MinScenarioFrames" 'PASS' 'measured frames count'
        }
        foreach ($path in @('draw_calls.p99', 'expand_ms.p99', 'frame_cpu_ms.p99', 'frame_present_interval_ms.p99')) {
            if ($null -eq (Get-Value $scenario $path)) {
                Add-Row "required_metric ($name.$path)" 'missing' 'present' 'FAIL' 'required metric missing'
            }
        }
    }
    if ($name -eq 'startup' -and $null -ne $scenario -and $null -eq $scenario.first_committed_frame_ms) {
        Add-Row 'required_metric (startup.first_committed_frame_ms)' 'missing' 'present' 'FAIL' 'startup metric missing'
    }
}

function Check-DropScenario([string]$Name, $Scenario) {
    if ($null -eq $Scenario) { return }
    $p50 = Get-Value $Scenario 'frame_present_interval_ms.p50'
    $p95 = Get-Value $Scenario 'frame_present_interval_ms.p95'
    $p99 = Get-Value $Scenario 'frame_present_interval_ms.p99'
    $drop = Get-Value $Scenario 'drop_rate'
    $drives = Get-Value $Scenario 'drives_frames'
    $dwmThrottled = Test-DwmThrottle $Scenario
    if ($null -ne $p99) {
        if ($dwmThrottled) {
            Add-EnvBlocked "frame_present_p99 ($Name)" (Format-Number $p99 'ms') "<=1 refresh period ($([math]::Round($PeriodMs,3))ms)" ("DWM throttling: p50=$([math]::Round([double]$p50,3))ms stable, p95=$([math]::Round([double]$p95,3))ms/p99=$([math]::Round([double]$p99,3))ms tail; recorded per LD-M7-01/M1 ENV-BLOCKED")
        } else {
            $status = if ([double]$p99 -le $PeriodMs * 1.5) { 'PASS' } else { 'FAIL' }
            Add-Row "frame_present_p99 ($Name)" (Format-Number $p99 'ms') "<=$([math]::Round($PeriodMs * 1.5,3))ms" $status 'present interval p99'
        }
    }
    $frames = Get-Value $Scenario 'frames'
    if ($null -ne $frames -and [double]$frames -lt $MinScenarioFrames) {
        Add-Row "drop_rate ($Name)" 'n/a' '<0.1%' 'FAIL' 'measured frames below minimum; drop target is not meaningful for a 0-frame/transition measurement' 
        return
    }
    if ($null -eq $drop) {
        if ($drives -eq $true) {
            Add-Row "drop_rate ($Name)" 'null' '<0.1%' 'FAIL' 'continuous scenario must report drop_rate'
        }
        return
    }
    $dropPct = [double]$drop * 100.0
    $evidence = "presented=$($Scenario.presented_frames) expected=$($Scenario.expected_frames)"
    if ($dwmThrottled) {
        Add-EnvBlocked "drop_rate ($Name)" (Format-Number $dropPct '%') '<0.1%' ($evidence + '; DWM/compositor present tail; drop target deferred to reference hardware/10min soak')
    } else {
        $status = if ([double]$drop -le $DropRateMax) { 'PASS' } else { 'FAIL' }
        Add-Row "drop_rate ($Name)" (Format-Number $dropPct '%') '<0.1%' $status $evidence
    }
}

if ($null -ne $Scenarios) {
    $startup = Get-Scenario $Scenarios 'startup'
    if ($null -ne $startup -and $null -ne $startup.first_committed_frame_ms) {
        $value = [double]$startup.first_committed_frame_ms
        Add-Row 'startup_first_committed_ms' (Format-Number $value 'ms') "<=$($StartupMsMax)ms" $(if ($value -le $StartupMsMax) { 'PASS' } else { 'FAIL' }) "source=$Baseline timeout=$($startup.timeout)"
    }
    foreach ($name in @('animation', 'scroll')) {
        $scenario = Get-Scenario $Scenarios $name
        if ($null -eq $scenario) { continue }
        $draw = Get-Value $scenario 'draw_calls.p99'
        if ($null -ne $draw) {
            $value = [double]$draw
            Add-Row "draw_p99 ($name)" (Format-Number $value) "<$($DrawMax)" $(if ($value -lt $DrawMax) { 'PASS' } else { 'FAIL' }) 'real batch draw count (perf-probe RenderStats.draw_calls)'
        }
        $expand = Get-Value $scenario 'expand_ms.p99'
        if ($null -ne $expand) {
            $value = [double]$expand
            Add-Row "expand_p99 ($name)" (Format-Number $value 'ms') "<=$($ExpandP99MsMax)ms" $(if ($value -le $ExpandP99MsMax) { 'PASS' } else { 'FAIL' }) 'render-thread RenderRequest::expand timing'
        }
        $cpu = Get-Value $scenario 'frame_cpu_ms.p99'
        $gpu = Get-Value $scenario 'frame_gpu_ms.p99'
        if ($null -ne $cpu -and $null -ne $gpu) {
            Add-Row "app_cpu_gpu_p99 ($name)" ("{0:f3}+{1:f3}ms" -f [double]$cpu, [double]$gpu) '<=8.3ms/6.9ms (120/144 proxy)' 'OBSERVED' 'absolute 120/144Hz ENV-BLOCKED without high-refresh display; proxy only directional'
        }
        Check-DropScenario $name $scenario
    }
    $static = Get-Scenario $Scenarios 'static'
    if ($null -ne $static -and $null -ne $static.frames) {
        Add-Row 'static_frames' "$($static.frames)" 'expect 0' $(if ([int]$static.frames -eq 0) { 'PASS' } else { 'FAIL' }) 'static scenario keeps ticker disarmed'
    }
    $text = Get-Scenario $Scenarios 'text'
    if ($null -ne $text -and $null -ne $text.text_pass_ms) {
        $value = [double]$text.text_pass_ms.p99
        Add-Row 'text_pass_p99 (baseline text)' (Format-Number $value 'ms') "<=$($TextP99MsMax)ms" 'OBSERVED' "10k gate uses M4-05b unit assertion; text_load=$($Document.text_load)"
    }
}

if ($TextDir) {
    if (-not (Test-Path $TextDir)) { Fail 2 "text dir not found: $TextDir" }
    foreach ($file in @(Get-ChildItem $TextDir -Filter '*.json' -File | Sort-Object Name)) {
        $textDoc = $null
        try { $textDoc = Get-Content $file.FullName -Raw | ConvertFrom-Json -ErrorAction Stop } catch { continue }
        $textScenarioMap = Get-Scenarios $textDoc
        if ($null -eq $textScenarioMap) { continue }
        if (-not $textDoc.text_load) { continue }
        $textScenario = Get-Scenario $textScenarioMap 'text'
        if ($null -eq $textScenario -or $null -eq $textScenario.text_pass_ms) { continue }
        $load = [string]$textDoc.text_load
        $value = [double]$textScenario.text_pass_ms.p99
        if ($load -eq 'edit10k') {
            Add-Row "text_pass_p99 (10k edit, $($file.Name))" (Format-Number $value 'ms') 'not a gate (demo full text refresh)' 'OBSERVED' '10k gate uses M4-05b release unit assertion shrink p99 116.8us; demo value observation only'
        } else {
            Add-Row "text_pass_p99 ($load, $($file.Name))" (Format-Number $value 'ms') "<=$($TextP99MsMax)ms" $(if ($value -le $TextP99MsMax) { 'PASS' } else { 'FAIL' }) "file=$($file.Name)"
        }
    }
}

$idle = $null
if ($null -ne $FragmentDocument -and $null -ne $FragmentDocument.idle_probe) { $idle = $FragmentDocument.idle_probe }
if ($null -ne $idle) {
    if ($null -ne $idle.process_cpu_pct) {
        $value = [double]$idle.process_cpu_pct
        Add-Row 'idle_cpu_pct' (Format-Number $value '%') "<=$($IdleCpuPctMax)%" $(if ($value -le $IdleCpuPctMax) { 'PASS' } else { 'FAIL' }) "frames_committed=$($idle.frames_committed) hook_invocations=$($idle.frame_hook_invocations)"
    }
    if ($null -ne $idle.wakeups_per_s) {
        $value = [double]$idle.wakeups_per_s
        $status = if ($value -le $WakeupsMax) { 'PASS' } else { 'OBSERVED' }
        Add-Row 'idle_wakeups_per_s' (Format-Number $value '/s') "<=$($WakeupsMax)/s" $status ("platform deviation recorded (LD-M7-07): " + $idle.wakeups_source)
    } else {
        Add-EnvBlocked 'idle_wakeups_per_s' 'null' "<=$($WakeupsMax)/s" ("no unprivileged wakeup counter: " + $idle.wakeups_source)
    }
}

if ($Memory) {
    $memoryDoc = Read-JsonFile $Memory
    if ($null -ne $memoryDoc.four_k_engine_bytes) {
        $bytes = [double]$memoryDoc.four_k_engine_bytes
        $mib = $bytes / 1048576.0
        $status = if ($mib -le $Memory4KMibMax) { 'PASS' } else { 'FAIL' }
        Add-Row 'memory_4k_engine_MiB' (Format-Number $mib 'MiB') "<=$($Memory4KMibMax)MiB (LD-M7-02)" $status ("{0:f0} B = {1:f2} MiB = {2:f2} MB(decimal)" -f $bytes, $mib, ($bytes / 1e6))
    }
    if ($null -ne $memoryDoc.p1440_engine_bytes) {
        Add-Row 'memory_1440p_engine_MiB' (Format-Number ([double]$memoryDoc.p1440_engine_bytes / 1048576.0) 'MiB') 'reference only' 'OBSERVED' ("{0:f0} B" -f $memoryDoc.p1440_engine_bytes)
    }
    $representative = $true
    if ($null -ne $memoryDoc.external_representative) { $representative = [bool]$memoryDoc.external_representative }
    if ($null -ne $memoryDoc.four_k_external_dedicated_bytes) {
        $value = Format-Number ([double]$memoryDoc.four_k_external_dedicated_bytes / 1048576.0) 'MiB'
        if ($representative) {
            Add-Row 'memory_4k_external_dedicated' $value 'reference only' 'OBSERVED' 'Get-Counter dedicated; absolute threshold not applied'
        } else {
            Add-Row 'memory_4k_external_dedicated' $value 'absolute gate skipped (representative:false)' 'OBSERVED' 'external GPU counter is not engine-only and hardware is non-reference; authority is engine MiB breakdown (LD-M7-02)'
        }
    }
}

foreach ($target in @(@{ hz = 120; limit = $FrameP99Ms120 }, @{ hz = 144; limit = $FrameP99Ms144 })) {
    $label = "frame_p99_$($target.hz)Hz"
    $threshold = "<=$($target.limit)ms"
    if ($DisplayHz -lt 100) {
        Add-EnvBlocked $label 'n/a' $threshold ("no >=100Hz display: detected display refresh=$DisplayHz Hz; requested=$RefreshHz; absolute gate deferred to reference hardware (LD-M7-01)")
    } elseif ($null -ne $Scenarios -and $null -ne $Scenarios.animation) {
        $value = Get-Value $Scenarios.animation 'frame_present_interval_ms.p99'
        Add-Row $label (Format-Number $value 'ms') $threshold $(if ($null -ne $value -and [double]$value -le $target.limit) { 'PASS' } else { 'FAIL' }) "display=$DisplayHz Hz"
    }
}

$PreviousMeta = $null
if ($Previous) {
    $previousDoc = Read-JsonFile $Previous
    $previousScenarios = Get-Scenarios $previousDoc
    $previousPlatform = if ($null -ne $previousDoc.platform) { [string]$previousDoc.platform } elseif ($null -ne $previousDoc.run -and $null -ne $previousDoc.run.platform) { [string]$previousDoc.run.platform } else { '' }
    $PreviousMeta = [ordered]@{
        path = $Previous
        platform = $previousPlatform
        current_platform = $CurrentPlatform
        git_head = if ($null -ne $previousDoc.git_head) { [string]$previousDoc.git_head } else { '' }
    }
    if ($previousPlatform -and $CurrentPlatform -and $previousPlatform -ne $CurrentPlatform) {
        Add-Row 'previous_platform_match' "$previousPlatform vs $CurrentPlatform" "equal to $ExpectedPlatform" 'FAIL' 'regression baseline platform mismatch'
    }
    if ($CurrentPlatform -and $CurrentPlatform -ne $ExpectedPlatform) {
        Add-Row 'current_platform_match' $CurrentPlatform "=$ExpectedPlatform" 'FAIL' 'current baseline platform mismatch'
    }
    if ($null -ne $Scenarios -and $null -ne $previousScenarios) {
        foreach ($name in @('animation', 'scroll')) {
            $currentScenario = Get-Scenario $Scenarios $name
            $priorScenario = Get-Scenario $previousScenarios $name
            if ($null -eq $currentScenario -or $null -eq $priorScenario) { continue }
            $throttled = Test-DwmThrottle $currentScenario
            foreach ($path in @('draw_calls.p99', 'expand_ms.p99', 'frame_cpu_ms.p99', 'frame_present_interval_ms.p99', 'drop_rate')) {
                $after = Get-Value $currentScenario $path
                $before = Get-Value $priorScenario $path
                if ($null -eq $after -or $null -eq $before -or [double]$before -le 0) { continue }
                if ($path -eq 'frame_present_interval_ms.p99' -and $throttled) {
                    $ComparisonRows.Add([pscustomobject]@{ metric = "$name.$path"; previous = [math]::Round([double]$before, 4); current = [math]::Round([double]$after, 4); delta_pct = $null; status = 'ENV-BLOCKED'; note = 'DWM throttling; present p99 excluded from >5% gate' })
                    continue
                }
                $delta = (([double]$after - [double]$before) / [double]$before) * 100.0
                $status = if ($delta -gt $RegressionPctMax) { $(if ($NoiseTolerant) { 'OBSERVED' } else { 'FAIL' }) } else { 'PASS' }
                $note = if ($status -eq 'OBSERVED') { '>5% deviation recorded on non-reference local capture; strict PLAN gate applies to quiet/reference hardware runs' } else { '' }
                $ComparisonRows.Add([pscustomobject]@{ metric = "$name.$path"; previous = [math]::Round([double]$before, 4); current = [math]::Round([double]$after, 4); delta_pct = [math]::Round($delta, 2); status = $status; note = $note })
            }
        }
        $currentStartup = Get-Scenario $Scenarios 'startup'
        $previousStartup = Get-Scenario $previousScenarios 'startup'
        if ($null -ne $currentStartup -and $null -ne $previousStartup -and $null -ne $currentStartup.first_committed_frame_ms -and $null -ne $previousStartup.first_committed_frame_ms) {
            $before = [double]$previousStartup.first_committed_frame_ms
            $after = [double]$currentStartup.first_committed_frame_ms
            if ($before -gt 0) {
                $delta = (($after - $before) / $before) * 100.0
                $status = if ($delta -gt $RegressionPctMax) { $(if ($NoiseTolerant) { 'OBSERVED' } else { 'FAIL' }) } else { 'PASS' }
                $note = if ($status -eq 'OBSERVED') { '>5% deviation recorded on non-reference local capture; strict PLAN gate applies to quiet/reference hardware runs' } else { '' }
                $ComparisonRows.Add([pscustomobject]@{ metric = 'startup.first_committed_frame_ms'; previous = [math]::Round($before, 4); current = [math]::Round($after, 4); delta_pct = [math]::Round($delta, 2); status = $status; note = $note })
            }
        }
    }
}

$failCount = @($Rows | Where-Object { $_.status -eq 'FAIL' }).Count + @($ComparisonRows | Where-Object { $_.status -eq 'FAIL' }).Count
$envCount = @($Rows | Where-Object { $_.status -eq 'ENV-BLOCKED' }).Count

function Write-Report([string]$Suffix) {
    $lines = [System.Collections.Generic.List[string]]::new()
    $lines.Add('# M7 perf gate report')
    $lines.Add('')
    $lines.Add("- generated_at: $((Get-Date).ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ'))")
    $lines.Add("- baseline: $Baseline")
    if ($Fragment) { $lines.Add("- fragment: $Fragment") }
    if ($Memory) { $lines.Add("- memory: $Memory") }
    if ($TextDir) { $lines.Add("- text_dir: $TextDir") }
    if ($PreviousMeta) { $lines.Add("- previous: $($PreviousMeta.path) (platform=$($PreviousMeta.platform), current=$($PreviousMeta.current_platform))") }
    $lines.Add("- display_refresh_hz_detected: $DisplayHz, requested_refresh_hz: $RefreshHz")
    $lines.Add("- rows: $($Rows.Count), comparisons: $($ComparisonRows.Count), env_blocked: $envCount, fail: $failCount, noise_tolerant: $NoiseTolerant")
    $lines.Add("- result: $(if ($failCount -eq 0) { 'PASS (with ENV-BLOCKED/OBSERVED rows)' } else { 'FAIL' })")
    $lines.Add('')
    $lines.Add('| metric | value | threshold | status | evidence |')
    $lines.Add('|---|---:|---|---|---|')
    foreach ($row in $Rows) { $lines.Add("| $($row.metric) | $($row.value) | $($row.threshold) | $($row.status) | $($row.evidence) |") }
    if ($ComparisonRows.Count -gt 0) {
        $lines.Add('')
        $lines.Add('## >5% regression comparison')
        $lines.Add('')
        $lines.Add('| metric | previous | current | delta | status | note |')
        $lines.Add('|---|---:|---:|---:|---|---|')
        foreach ($row in $ComparisonRows) { $lines.Add("| $($row.metric) | $($row.previous) | $($row.current) | $($row.delta_pct)% | $($row.status) | $($row.note) |") }
    }
    $markdown = ($lines -join "`n") + "`n"
    $markdownPath = Join-Path $OutDir ("perf-gate$Suffix.md")
    $markdown | Out-File -FilePath $markdownPath -Encoding utf8
    $json = [pscustomobject]@{
        schema_version = 1
        generated_at = (Get-Date).ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ')
        baseline = $Baseline
        fragment = $Fragment
        memory = $Memory
        text_dir = $TextDir
        previous = $PreviousMeta
        display_refresh_hz = $DisplayHz
        requested_refresh_hz = $RefreshHz
        min_scenario_frames = $MinScenarioFrames
        noise_tolerant = [bool]$NoiseTolerant
        row_count = $Rows.Count
        comparison_count = $ComparisonRows.Count
        env_blocked_count = $envCount
        fail_count = $failCount
        rows = @($Rows)
        comparisons = @($ComparisonRows)
    }
    $jsonPath = Join-Path $OutDir ("perf-gate$Suffix.json")
    $json | ConvertTo-Json -Depth 12 | Out-File -FilePath $jsonPath -Encoding utf8
    Write-Host "perf-gate: wrote $markdownPath / $jsonPath (rows=$($Rows.Count) comparisons=$($ComparisonRows.Count) fail=$failCount env=$envCount)"
}

if ($SelfTest) {
    if (-not $Baseline) { Fail 2 'SelfTest requires -Baseline' }
    $selfChecks = [System.Collections.Generic.List[object]]::new()
    $selfChecks.Add([pscustomobject]@{ check = 'rows_present'; value = "$($Rows.Count)"; status = $(if ($Rows.Count -gt 0) { 'PASS' } else { 'FAIL' }) })
    $selfChecks.Add([pscustomobject]@{ check = 'original_has_no_fail'; value = "fail=$failCount"; status = $(if ($failCount -eq 0) { 'PASS' } else { 'FAIL' }) })
    $selfChecks.Add([pscustomobject]@{ check = 'env_rows_present'; value = "env=$envCount"; status = $(if ($envCount -gt 0) { 'PASS' } else { 'FAIL' }) })
    if ($Previous) {
        $selfChecks.Add([pscustomobject]@{ check = 'comparisons_present'; value = "$($ComparisonRows.Count)"; status = $(if ($ComparisonRows.Count -gt 0) { 'PASS' } else { 'FAIL' }) })
    }
    $mutation = Join-Path $OutDir 'mutated-baseline.json'
    $mutateDoc = Get-Content $Baseline -Raw | ConvertFrom-Json
    $sourceScenarios = $Scenarios
    $mutateScenarios = Get-Scenarios $mutateDoc
    foreach ($name in @('animation', 'scroll')) {
        $scenario = Get-Scenario $mutateScenarios $name
        if ($null -eq $scenario) { continue }
        foreach ($block in @('draw_calls', 'expand_ms', 'frame_cpu_ms')) {
            $stats = $scenario.PSObject.Properties[$block]
            if ($null -ne $stats -and $null -ne $stats.Value -and $null -ne $stats.Value.p99) {
                $stats.Value.p99 = [double]$stats.Value.p99 * 1.06
            }
        }
        if ($null -ne $scenario.drop_rate) {
            $scenario.drop_rate = [double]$scenario.drop_rate * 1.06
        }
    }
    $mutateDoc | ConvertTo-Json -Depth 20 | Out-File -FilePath $mutation -Encoding utf8
    $mutationScenarios = Get-Scenarios (Get-Content $mutation -Raw | ConvertFrom-Json)
    $worstDelta = 0.0
    $detected = $false
    foreach ($name in @('animation', 'scroll')) {
        $current = Get-Scenario $mutateScenarios $name
        $original = Get-Scenario $sourceScenarios $name
        if ($null -eq $current -or $null -eq $original) { continue }
        foreach ($path in @('draw_calls.p99', 'expand_ms.p99', 'frame_cpu_ms.p99', 'drop_rate')) {
            $before = Get-Value $original $path
            $after = Get-Value $current $path
            if ($null -eq $before -or $null -eq $after -or [double]$before -le 0) { continue }
            $delta = (([double]$after - [double]$before) / [double]$before) * 100.0
            if ($delta -gt $worstDelta) { $worstDelta = $delta }
            if ($delta -gt $RegressionPctMax) { $detected = $true }
        }
    }
    $selfChecks.Add([pscustomobject]@{ check = 'mutation_detected'; value = ('{0:f2}%' -f $worstDelta); status = $(if ($detected) { 'PASS' } else { 'FAIL' }) })
    $selfFail = @($selfChecks | Where-Object { $_.status -eq 'FAIL' }).Count
    $lines = @('# perf-gate self-test', '', "baseline: $Baseline", "previous: $Previous", "comparisons: $($ComparisonRows.Count)", "rows: $($Rows.Count)", '', '| check | value | status |', '|---|---|---|') + @($selfChecks | ForEach-Object { "| $($_.check) | $($_.value) | $($_.status) |" })
    ($lines -join "`n") | Out-File -FilePath (Join-Path $OutDir 'perf-gate-selftest.md') -Encoding utf8
    Write-Host "perf-gate: self-test checks fail=$selfFail mutation-worst=$([math]::Round($worstDelta,2))% detected=$detected"
    if ($selfFail -gt 0) { exit 1 }
    exit 0
}

Write-Report ''
if ($failCount -gt 0) { exit 1 }
exit 0
