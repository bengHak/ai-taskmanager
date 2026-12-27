param(
    [Parameter(Mandatory)][ValidateSet('Doctor', 'Register', 'Preview', 'Session', 'Unregister', 'Cleanup', 'CommandDrilldown', 'CommandTriage', 'CommandMean', 'UsageComparison', 'SlowestToolCalls', 'BotFinish')][string]$Action,
    [Parameter(Mandatory)][string]$Package,
    [string]$ExtensionId,
    [string]$SessionTitle
)

$ErrorActionPreference = 'Stop'
trap {
    [Console]::Error.WriteLine($_.ScriptStackTrace)
    throw $_
}
$registryPath = 'Software\Google\Chrome\NativeMessagingHosts\org.aitm.bridge'
$manifest = Join-Path $env:LOCALAPPDATA 'AITM\NativeMessagingHosts\org.aitm.bridge.json'
$desktopExe = Join-Path $Package 'aitm-desktop.exe'
$previewDesktopId = $null

function Assert-CleanSlot {
    foreach ($hive in 'CurrentUser', 'LocalMachine') {
        foreach ($view in 'Registry32', 'Registry64') {
            $base = [Microsoft.Win32.RegistryKey]::OpenBaseKey($hive, $view)
            try {
                $key = $base.OpenSubKey($registryPath)
                if ($null -ne $key) {
                    $key.Dispose()
                    throw "Use an isolated Windows user and machine with an empty AITM Chrome registration slot ($hive/$view)."
                }
            } finally { $base.Dispose() }
        }
    }
}

function Get-TestDesktop {
    Get-Process -Name 'aitm-desktop' -ErrorAction SilentlyContinue |
        Where-Object { $_.Path -eq $desktopExe -and ($null -eq $previewDesktopId -or $_.Id -eq $previewDesktopId) }
}

function Stop-TestDesktop {
    foreach ($process in Get-TestDesktop) {
        $process.Kill()
        if (!$process.WaitForExit(10000)) { throw 'Packaged desktop did not stop.' }
    }
}

function Assert-TestRegistration($Key) {
    if ($null -eq $Key -or $Key.ValueCount -ne 1 -or $Key.SubKeyCount -ne 0 -or
        $Key.GetValue('') -isnot [string] -or [IO.Path]::GetFullPath($Key.GetValue('')) -ne $manifest -or
        $Key.GetValueKind('') -ne [Microsoft.Win32.RegistryValueKind]::String) {
        throw 'The registration slot does not contain only this test registration. It was preserved.'
    }
}

if ($Action -eq 'Doctor') {
    Assert-CleanSlot
    if (Test-Path -LiteralPath $env:AITM_HOME) { throw 'Doctor requires a fresh test profile.' }
    $env:Path = "$env:SystemRoot\System32;$env:SystemRoot"
    Set-Location -LiteralPath $Package
    $version = (Get-Content -Raw -LiteralPath '.\extension\manifest.json' | ConvertFrom-Json).version
    $output = .\aitm.exe doctor
    if ($LASTEXITCODE -ne 0 -or ($output -join "`n") -notmatch "(?m)^Observation Doctor .+ app $([regex]::Escape($version)) \(" -or
        ($output -join "`n") -notmatch '(?m)^IPC .+ Collector offline') {
        throw "Packaged Doctor failed. Exit $LASTEXITCODE. $output"
    }
    $json = .\aitm.exe doctor --json
    if ($LASTEXITCODE -ne 0) { throw "Packaged Doctor JSON failed. Exit $LASTEXITCODE." }
    $report = ($json -join "`n") | ConvertFrom-Json
    $ipc = $report.checks | Where-Object { $_.component -eq 'IPC' }
    if ($report.app_version -ne $version -or $report.checked_at -le 0 -or $report.repair -or
        $ipc.finding -ne 'offline' -or (Test-Path -LiteralPath $env:AITM_HOME)) {
        throw 'Packaged Doctor did not report an offline collector and preserve the fresh profile.'
    }
    Assert-CleanSlot
    Write-Output "PowerShell in the extracted ZIP root with spaces and a system-only PATH ran .\aitm.exe doctor and .\aitm.exe doctor --json. Both exited 0, reported AITM $version and an offline collector, and left the fresh profile and Chrome registration untouched."
    return
}

if ($Action -eq 'Cleanup') {
    try { Stop-TestDesktop } finally {
        $base = [Microsoft.Win32.RegistryKey]::OpenBaseKey('CurrentUser', 'Registry64')
        try {
            $key = $base.OpenSubKey($registryPath)
            if ($null -ne $key) {
                try { Assert-TestRegistration $key } finally { $key.Dispose() }
                $base.DeleteSubKey($registryPath)
            }
        } finally { $base.Dispose() }
        Assert-CleanSlot
    }
    return
}

if ($Action -eq 'Unregister') {
    $isolatedAppData = Join-Path (Split-Path -Parent $Package) 'local-app-data'
    if ($env:LOCALAPPDATA -ne $isolatedAppData -or $ExtensionId -cnotmatch '^[a-p]{32}$') {
        throw 'The packaged removal check requires the isolated LOCALAPPDATA and original extension ID.'
    }
    $cli = Join-Path $Package 'aitm.exe'
    $noPython = Join-Path $isolatedAppData 'no-python'
    $null = [IO.Directory]::CreateDirectory($noPython)

    function Invoke-Unregister([string]$ExpectedError) {
        $info = [Diagnostics.ProcessStartInfo]::new($cli, 'chrome unregister')
        $info.WorkingDirectory = $Package
        $info.UseShellExecute = $false
        $info.RedirectStandardOutput = $true
        $info.RedirectStandardError = $true
        $info.EnvironmentVariables['PATH'] = $noPython
        $process = [Diagnostics.Process]::Start($info)
        try {
            $output = $process.StandardOutput.ReadToEndAsync()
            $errors = $process.StandardError.ReadToEndAsync()
            if (!$process.WaitForExit(10000)) {
                $process.Kill()
                throw 'Packaged unregistration timed out.'
            }
            if ($ExpectedError) {
                if ($process.ExitCode -eq 0 -or !$errors.Result.Contains($ExpectedError)) {
                    throw "Expected '$ExpectedError'. Exit $($process.ExitCode): $($errors.Result)"
                }
            } elseif ($process.ExitCode -ne 0 -or $output.Result -notmatch 'Cleared Chrome native host registration') {
                throw "Unregistration failed. Exit $($process.ExitCode): $($errors.Result) $($output.Result)"
            }
        } finally { $process.Dispose() }
    }

    $sentinel = Join-Path (Split-Path -Parent $manifest) 'org.example.foreign.json'
    $foreign = '{"name":"org.example.foreign"}'
    [IO.File]::WriteAllText($sentinel, $foreign)
    $original = [IO.File]::ReadAllText($manifest)
    $base = [Microsoft.Win32.RegistryKey]::OpenBaseKey('CurrentUser', 'Registry64')
    try {
        $key = $base.OpenSubKey($registryPath, $true)
        try {
            Assert-TestRegistration $key
            $key.SetValue('', $sentinel)
            try {
                Invoke-Unregister 'uses a different manifest'
                if ($key.GetValue('') -ne $sentinel -or [IO.File]::ReadAllText($manifest) -cne $original) {
                    throw 'The CLI changed the foreign registry value or the managed manifest.'
                }
            } finally {
                if ($key.GetValue('') -eq $sentinel) { $key.SetValue('', $manifest) }
            }
        } finally { if ($null -ne $key) { $key.Dispose() } }

        Invoke-Unregister
        Assert-CleanSlot
        if (Test-Path -LiteralPath $manifest) { throw 'The managed manifest survived unregistration.' }
        Invoke-Unregister

        $newId = if ($ExtensionId -ne ('a' * 32)) { 'a' * 32 } else { 'b' * 32 }
        $configured = & python (Join-Path $Package 'configure.py') chrome --register --binary $cli --extension-id $newId
        if ($LASTEXITCODE -ne 0 -or $configured -ne $manifest) { throw 'Packaged re-registration failed.' }
        $key = $base.OpenSubKey($registryPath)
        try { Assert-TestRegistration $key } finally { if ($null -ne $key) { $key.Dispose() } }
        $data = [IO.File]::ReadAllText($manifest) | ConvertFrom-Json
        if ($data.name -ne 'org.aitm.bridge' -or $data.path -ne $cli -or
            $data.allowed_origins.Count -ne 1 -or $data.allowed_origins[0] -ne "chrome-extension://$newId/") {
            throw 'The re-registered manifest does not match the packaged CLI and new extension ID.'
        }
        Invoke-Unregister
        Assert-CleanSlot
        if ((Test-Path -LiteralPath $manifest) -or [IO.File]::ReadAllText($sentinel) -cne $foreign -or
            !(Test-Path -LiteralPath $cli -PathType Leaf)) {
            throw 'Removal must clear the managed manifest and preserve the foreign file and packaged CLI.'
        }
    } finally { $base.Dispose() }
    Write-Output 'The packaged CLI removed the exact HKCU key and manifest without Python on PATH, tolerated repeat removal, and removed a registration made with a different ID. It rejected the foreign registry target and preserved the sentinel.'
    return
}

Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes
Add-Type @'
using System;
using System.ComponentModel;
using System.Runtime.InteropServices;

public static class WindowClick {
    [StructLayout(LayoutKind.Sequential)]
    struct Point { public int X, Y; }

    [DllImport("user32.dll")]
    static extern IntPtr SetThreadDpiAwarenessContext(IntPtr context);
    [DllImport("user32.dll", SetLastError = true)]
    static extern bool ScreenToClient(IntPtr window, ref Point point);
    [DllImport("user32.dll", SetLastError = true)]
    static extern bool PostMessage(IntPtr window, uint message, IntPtr wParam, IntPtr lParam);

    public static void Key(IntPtr window, int key) {
        if (!PostMessage(window, 0x0100, new IntPtr(key), new IntPtr(1)) ||
            !PostMessage(window, 0x0101, new IntPtr(key), new IntPtr(unchecked((int)0xc0000001))))
            throw new Win32Exception();
    }

    public static void WheelDown(IntPtr window, int screenX, int screenY) {
        // WM_MOUSEWHEEL uses physical screen coordinates, as do UIA bounds.
        var position = new IntPtr((screenY << 16) | (screenX & 0xffff));
        if (!PostMessage(window, 0x020A, new IntPtr((-8 * 120) << 16), position))
            throw new Win32Exception();
    }

    public static void At(IntPtr window, int x, int y) {
        var previous = SetThreadDpiAwarenessContext(new IntPtr(-4)); // Per-monitor DPI aware v2.
        try {
            var point = new Point { X = x, Y = y };
            if (!ScreenToClient(window, ref point)) throw new Win32Exception();
            var position = new IntPtr((point.Y << 16) | (point.X & 0xffff));
            if (!PostMessage(window, 0x0201, new IntPtr(1), position) ||
                !PostMessage(window, 0x0202, IntPtr.Zero, position)) throw new Win32Exception();
        } finally {
            if (previous != IntPtr.Zero) SetThreadDpiAwarenessContext(previous);
        }
    }
}
'@

function Wait-UI([string]$Label, [switch]$Prefix, [switch]$Editable, [string]$AutomationId, [string]$AutomationIdPrefix,
                 [switch]$ExactButton) {
    $condition = if ($Prefix) {
        [System.Windows.Automation.PropertyCondition]::new(
            [System.Windows.Automation.AutomationElement]::ControlTypeProperty,
            [System.Windows.Automation.ControlType]::Button)
    } elseif ($Label) {
        [System.Windows.Automation.PropertyCondition]::new(
            [System.Windows.Automation.AutomationElement]::NameProperty, $Label)
    } else {
        [System.Windows.Automation.Condition]::TrueCondition
    }
    if ($ExactButton) {
        $buttonCondition = [System.Windows.Automation.PropertyCondition]::new(
            [System.Windows.Automation.AutomationElement]::ControlTypeProperty,
            [System.Windows.Automation.ControlType]::Button)
        $condition = [System.Windows.Automation.AndCondition]::new(
            [System.Windows.Automation.Condition[]]@($condition, $buttonCondition))
    }
    if ($Editable) {
        $valueCondition = [System.Windows.Automation.PropertyCondition]::new(
            [System.Windows.Automation.AutomationElement]::IsValuePatternAvailableProperty, $true)
        $condition = [System.Windows.Automation.AndCondition]::new(
            [System.Windows.Automation.Condition[]]@($condition, $valueCondition))
    }
    if ($AutomationId) {
        $idCondition = [System.Windows.Automation.PropertyCondition]::new(
            [System.Windows.Automation.AutomationElement]::AutomationIdProperty, $AutomationId)
        $condition = [System.Windows.Automation.AndCondition]::new(
            [System.Windows.Automation.Condition[]]@($condition, $idCondition))
    }
    $scope = [System.Windows.Automation.TreeScope]::Descendants
    $timer = [Diagnostics.Stopwatch]::StartNew()
    do {
        $process = Get-TestDesktop | Select-Object -First 1
        if ($null -ne $process -and $process.MainWindowHandle -ne [IntPtr]::Zero) {
            try {
                $window = [System.Windows.Automation.AutomationElement]::FromHandle($process.MainWindowHandle)
                if ($null -ne $window -and ($Prefix -or $AutomationIdPrefix)) {
                    foreach ($element in $window.FindAll($scope, $condition)) {
                        $current = $element.Current
                        if ($Prefix -and !([string]$current.Name).StartsWith($Label, [StringComparison]::Ordinal)) {
                            continue
                        }
                        if ($AutomationIdPrefix -and !([string]$current.AutomationId).StartsWith($AutomationIdPrefix, [StringComparison]::Ordinal)) {
                            continue
                        }
                        return $element
                    }
                } elseif ($null -ne $window) {
                    $element = $window.FindFirst($scope, $condition)
                    if ($null -ne $element) { return $element }
                }
            } catch [System.Windows.Automation.ElementNotAvailableException] {
                # Reacquire the window when GPUI replaces a node during render.
            }
        }
        Start-Sleep -Milliseconds 150
    } while ($timer.Elapsed.TotalSeconds -lt 15)
    $session = [Diagnostics.Process]::GetCurrentProcess().SessionId
    throw "Could not find '$Label' (AutomationId '$AutomationId', prefix '$AutomationIdPrefix') in the packaged desktop via UI Automation (Windows session $session)."
}

function Click-Button([string]$Label, [string]$AutomationId, [switch]$Prefix, [string]$AutomationIdPrefix) {
    $element = Wait-UI $Label -AutomationId $AutomationId -Prefix:$Prefix -AutomationIdPrefix $AutomationIdPrefix
    $pattern = $null
    if ($element.TryGetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern, [ref]$pattern)) {
        $pattern.Invoke()
    } elseif ($element.TryGetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern, [ref]$pattern)) {
        $pattern.Toggle()
    } else {
        # AccessKit leaves InvokePattern off selected and expandable controls.
        # Target the desktop window directly using the button's UIA bounds.
        $rect = $element.Current.BoundingRectangle
        if ($rect.IsEmpty) { throw "No bounds for '$Label'." }
        $process = Get-TestDesktop | Select-Object -First 1
        [WindowClick]::At($process.MainWindowHandle, ($rect.X + $rect.Width / 2), ($rect.Y + $rect.Height / 2))
    }
}

function Open-CommandOrigin {
    $dot = [char]0x00B7
    Click-Button "Open session $dot QA Command Session" -AutomationId 'tc-log-session-0'
    $detail = Wait-UI 'Session Detail' -AutomationId 'session-detail'
    if ($detail.Current.ControlType -ne [System.Windows.Automation.ControlType]::Group) {
        throw 'Session Detail must be an accessible group.'
    }
    $null = Wait-UI 'QA Command Session' -AutomationId 'detail-title'
    $null = Wait-UI 'Edit name' -AutomationId 'rename' -ExactButton
}

if ($Action -eq 'BotFinish') {
    $dot = [char]0x00B7
    $dash = [char]0x2014
    $root = Join-Path ([IO.Path]::GetTempPath()) ("AITM Bot " + [guid]::NewGuid())
    $null = [IO.Directory]::CreateDirectory($root)
    $env:HOME = $env:USERPROFILE = $root
    $env:APPDATA = Join-Path $root 'Roaming'
    $env:LOCALAPPDATA = Join-Path $root 'Local'
    $env:AITM_HOME = Join-Path $root 'Data'
    $env:AITM_AUTO_DISCOVERY = '0'
    $env:AITM_SKIP_ONBOARDING = $env:AITM_DISABLE_UPDATE_CHECK = '1'
    $env:AITM_LOCALE = 'en'
    $env:HERMES_HOME = Join-Path $root 'Hermes'
    $env:ORCA_DATA_DIR = Join-Path $root 'Orca'
    $env:ORCA_CLI_COMMAND = Join-Path $root 'orca.cmd'
    # As in the package preview, only the harness may start the collector.
    # Otherwise the desktop can win the startup race and leave its own daemon.
    $env:AITM_PREVIEW_MANAGES_COLLECTOR = '1'
    function Stop-BotFixtureProcess($Process) {
        if ($null -eq $Process) { return }
        try {
            if (!$Process.HasExited) { $Process.Kill() }
            if (!$Process.WaitForExit(10000)) { throw "Fixture PID $($Process.Id) did not stop." }
        } finally { $Process.Dispose() }
    }
    $collector = $desktop = $null
    try {
        # The local CLI supplies dispatch metadata only. No item links supply a time.
        @'
@echo off
if "%~1 %~2"=="bot list" echo {"ok":true,"result":{"bots":[{"id":"a","name":"Atlas"}]}}
if "%~1 %~2"=="bot chats" echo {"ok":true,"result":{"chats":[]}}
if "%~1 %~2"=="bot item" echo {"ok":true,"result":{"botId":"a","items":[]}}
if "%~1 %~2"=="bot work" type "%~dp0work.json"
if "%~1 %~2"=="agent list" echo {"ok":true,"result":{"agents":[]}}
if "%~1 %~2"=="orchestration worker-show" echo {"ok":true,"result":{"dispatch":{"id":"%~4","taskId":"shared","runId":"run-%~4","status":"completed"}}}
'@ | Set-Content -Encoding Ascii -LiteralPath $env:ORCA_CLI_COMMAND
        $work = Join-Path $root 'work.json'
        $rows = @(
            @{dispatchId='solo'; state='succeeded'; startedAt=1798295008000; settledAt=1798297679000},
            @{dispatchId='missing'; state='succeeded'; startedAt=1798294800000}
        )
        function Write-Work {
            @{ok=$true; result=@{items=$rows}} | ConvertTo-Json -Depth 5 -Compress |
                Set-Content -Encoding Ascii -LiteralPath $work
        }
        function Assert-Finish {
            $local = [DateTimeOffset]::FromUnixTimeMilliseconds($rows[0].settledAt).LocalDateTime
            $stamp = $local.ToString('MM/dd HH:mm', [Globalization.CultureInfo]::InvariantCulture)
            $prefix = "Orca / Atlas $dot Worker $dot"
            $expected = @("$prefix solo $dot Completed $dot $stamp", "$prefix missing $dot Completed $dot $dash")
            for ($i = 0; $i -lt $expected.Count; $i++) {
                $row = Wait-UI $expected[$i] -Prefix -AutomationId "bots-row-3-$i"
                $actual = $row.Current.Name.TrimEnd()
                if ($actual -cne $expected[$i]) { throw "Unexpected worker label: $actual" }
                Write-Output $actual
            }
        }
        Write-Work
        $collector = Start-Process (Join-Path $Package 'aitm-daemon.exe') -PassThru
        $timer = [Diagnostics.Stopwatch]::StartNew()
        while (!(Test-Path -LiteralPath (Join-Path $env:AITM_HOME 'ipc.key'))) {
            if ($collector.HasExited -or $timer.Elapsed.TotalSeconds -ge 15) {
                throw 'The isolated BotFinish collector did not start.'
            }
            Start-Sleep -Milliseconds 50
        }
        $null = & (Join-Path $Package 'aitm.exe') snapshot
        if ($LASTEXITCODE -ne 0 -or $collector.HasExited) { throw 'BotFinish collector is unavailable.' }
        $desktop = Start-Process $desktopExe -PassThru
        $previewDesktopId = $desktop.Id
        Click-Button 'By bot' -AutomationId 'view-bots'
        Assert-Finish
        $rows[0].settledAt = 1798298341000
        Write-Work
        Assert-Finish
        if ($collector.HasExited) { throw 'The owned BotFinish collector exited early.' }
    } finally {
        try { Stop-BotFixtureProcess $desktop } finally { Stop-BotFixtureProcess $collector }
        Remove-Item -Recurse -Force -LiteralPath $root
        Write-Output 'Stopped the owned BotFinish desktop and collector and removed the isolated profile.'
    }
    return
}

if ($Action -eq 'CommandDrilldown') {
    $dot = [char]0x00B7
    $arrow = [char]0x25BE
    $clear = [char]0x2715
    Click-Button 'Tool Calls'
    Click-Button '1h' -AutomationId 'tc-win-1h'
    Click-Button 'Stats' -AutomationId 'tc-layout-stats'
    Click-Button "Source: All $arrow" -AutomationId 'tc-source-toggle'
    Click-Button 'Codex' -AutomationId 'tc-source-opt-Codex'
    $null = Wait-UI "Source: Codex $arrow" -AutomationId 'tc-source-toggle'
    Click-Button 'By Model (' -AutomationId 'tc-stats-tab-model' -Prefix
    Click-Button "command-model $dot 3" -AutomationIdPrefix 'tc-stat-model-'
    $null = Wait-UI "Model: command-model $clear" -AutomationId 'tc-log-pill-model'
    Click-Button 'Stats' -AutomationId 'tc-layout-stats'
    Click-Button 'By Command' -AutomationId 'tc-stats-tab-command'
    Click-Button 'git status' -AutomationId 'tc-command-git status'
    $null = Wait-UI "Command: git status $clear" -AutomationId 'tc-log-pill-command'
    $null = Wait-UI 'Tool Call Log (2)'
    $null = Wait-UI "exec_command $dot git status --porcelain qa-legacy" -Prefix
    Click-Button 'Failed' -AutomationId 'tc-log-status-failed'
    $null = Wait-UI 'Tool Call Log (1)'
    $failedRow = "exec_command $dot git status --short qa-failure $dot QA Command Session $dot Failed"
    Click-Button $failedRow -AutomationId 'tc-log-row-0'
    $null = Wait-UI '2.40s (2400ms)'
    Open-CommandOrigin
    Click-Button 'Close' -AutomationId 'dismiss'
    $null = Wait-UI $failedRow -AutomationId 'tc-log-row-0' -ExactButton
    $null = Wait-UI 'Tool Call Log (1)'
    Click-Button "Command: git status $clear" -AutomationId 'tc-log-pill-command'
    $null = Wait-UI 'Tool Call Log (2)'
    $null = Wait-UI "exec_command $dot echo git status argument-only" -Prefix
    Click-Button 'Reset' -AutomationId 'tc-log-reset'
    $null = Wait-UI 'Tool Call Log (5)'
    Write-Output 'The packaged desktop opened exact command calls with combined source, model and time filters, displayed a failed call duration, opened its originating Session Detail, and cleared the command independently.'
    return
}

if ($Action -eq 'SlowestToolCalls') {
    . (Join-Path $PSScriptRoot 'windows-command-qa.ps1')
    $dot = [char]0x00B7
    $arrow = [char]0x25BE
    $clear = [char]0x2715

    function Send-LogKey([int]$Code) {
        # Post to the isolated test window only. Never send global input.
        $process = Get-TestDesktop | Select-Object -First 1
        if (!$process -or $process.MainWindowHandle -eq [IntPtr]::Zero) { throw 'Missing desktop window.' }
        [WindowClick]::Key($process.MainWindowHandle, $Code)
    }

    $logCache = [System.Windows.Automation.CacheRequest]::new()
    $logCache.Add([System.Windows.Automation.AutomationElement]::AutomationIdProperty)
    $logCache.Add([System.Windows.Automation.AutomationElement]::NameProperty)
    $logCache.Add([System.Windows.Automation.AutomationElement]::HasKeyboardFocusProperty)
    function Get-LogViewport {
        $process = Get-TestDesktop | Select-Object -First 1
        if (!$process -or $process.MainWindowHandle -eq [IntPtr]::Zero) { throw 'Missing desktop window.' }
        try {
            $window = [System.Windows.Automation.AutomationElement]::FromHandle($process.MainWindowHandle)
            $request = $logCache.Activate()
            try {
                $elements = @($window.FindAll([System.Windows.Automation.TreeScope]::Descendants,
                    [System.Windows.Automation.Condition]::TrueCondition))
            } finally {
                $request.Dispose()
            }
            Read-LogViewport $elements
        } catch [System.Windows.Automation.ElementNotAvailableException] {
            return @{ Problem = 'UI Automation invalidated the log during capture.' }
        }
    }

    function Move-LogTo([int]$Through) {
        Send-LogKey 0x1B # Leave the search field if it was editing.
        Move-LogViewport -Through $Through -ReadSample { Get-LogViewport } -SendKey { param($key) Send-LogKey $key }
    }

    function Wait-LogRow([int]$Index, [string]$Target, [string]$Tool = 'exec_command', [string]$Status) {
        $label = "$Tool $dot $Target $dot "
        if ($Status) { $label += "QA Command Session $dot $Status" }
        try {
            $null = Wait-UI $label -AutomationId "tc-log-row-$Index" -Prefix:(!$Status) -ExactButton:([bool]$Status)
        } catch {
            $sample = Get-LogViewport
            $actual = if ($sample.Labels) { $sample.Labels[$Index] }
            throw "$($_.Exception.Message) $($sample.Summary) $($sample.Problem) Actual row $Index [$actual]."
        }
    }

    Click-Button -AutomationId 'Tool Calls'
    Click-Button -AutomationId 'tc-win-1h'
    Click-Button -AutomationId 'tc-layout-log'
    $null = Wait-UI 'Tool Call Log (214)'
    Wait-LogRow 0 'echo git status qa-control'
    # Exercise the real GPUI wheel route before checking exact keyboard positions.
    # Require a later row to be mounted and the original first row to be gone.
    $rect = (Wait-UI -AutomationId 'tc-log-row-3').Current.BoundingRectangle
    if ($rect.IsEmpty) { throw 'No visible log row for the wheel check.' }
    $process = Get-TestDesktop | Select-Object -First 1
    if (!$process -or $process.MainWindowHandle -eq [IntPtr]::Zero) { throw 'Missing desktop window.' }
    [WindowClick]::WheelDown($process.MainWindowHandle, ($rect.X + $rect.Width / 2), ($rect.Y + $rect.Height / 2))
    $timer = [Diagnostics.Stopwatch]::StartNew()
    do {
        Start-Sleep -Milliseconds 100
        $sample = Get-LogViewport
        if (!$sample.Problem -and $sample.First -gt 0) { break }
        if ($timer.Elapsed.TotalSeconds -gt 10) {
            throw "Wheel did not advance the virtual log viewport. $($sample.Summary) $($sample.Problem)"
        }
    } while ($true)
    Send-LogKey 0x24 # Home
    Wait-LogRow 0 'echo git status qa-control'
    Click-Button 'Slowest first' -AutomationId 'tc-log-sort-slowest'
    Wait-LogRow 0 'git status qa-other-client' 'Bash'
    Wait-LogRow 3 'git status qa-rank-slowest'
    $field = Wait-UI -AutomationId 'tc-search' -Editable
    $field.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern).SetValue('qa-rank-tie')
    $null = Wait-UI 'Tool Call Log (2)'
    Wait-LogRow 0 'git status qa-rank-tie-new'
    Wait-LogRow 1 'git status qa-rank-tie-old'
    $field = Wait-UI -AutomationId 'tc-search' -Editable
    $field.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern).SetValue('')
    $null = Wait-UI 'Tool Call Log (214)'
    Click-Button -AutomationId 'tc-log-sort-newest'
    Wait-LogRow 0 'echo git status qa-control'

    Click-Button -AutomationId 'tc-layout-stats'
    Click-Button -AutomationId 'tc-source-toggle'
    Click-Button 'Codex' -AutomationId 'tc-source-opt-Codex'
    $null = Wait-UI "Source: Codex $arrow" -AutomationId 'tc-source-toggle'
    Click-Button -AutomationId 'tc-stats-tab-model'
    Click-Button "command-model $dot 212" -AutomationIdPrefix 'tc-stat-model-'
    $null = Wait-UI "Model: command-model $clear" -AutomationId 'tc-log-pill-model'
    Click-Button -AutomationId 'tc-layout-stats'
    Click-Button -AutomationId 'tc-stats-tab-command'
    Click-Button 'git status' -AutomationId 'tc-command-git status'
    $null = Wait-UI "Command: git status $clear" -AutomationId 'tc-log-pill-command'
    $null = Wait-UI 'Tool Call Log (211)'
    Wait-LogRow 0 'git status qa-rank-untimed'
    Move-LogTo 100
    Wait-LogRow 99 'git status qa-rank-099' -Status Completed
    Wait-LogRow 100 'git status qa-rank-promoted' -Status Completed
    Click-Button -AutomationId 'tc-log-sort-oldest'
    Wait-LogRow 0 'git status qa-rank-210'
    Move-LogTo 100
    Wait-LogRow 99 'git status qa-rank-111' -Status Completed
    Wait-LogRow 100 'git status qa-rank-110' -Status Completed
    Click-Button -AutomationId 'tc-log-sort-slowest'
    Wait-LogRow 0 'git status qa-rank-slowest'
    Click-Button -AutomationId 'tc-log-row-0'
    $null = Wait-UI '1m 2s (62000ms)'
    Click-Button -AutomationId 'tc-log-row-0'

    $field = Wait-UI -AutomationId 'tc-search' -Editable
    $field.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern).SetValue('qa-rank-tie')
    $null = Wait-UI 'Tool Call Log (0)'
    $null = Wait-UI 'No tool calls match the active filters.'
    $field = Wait-UI -AutomationId 'tc-search' -Editable
    $field.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern).SetValue('exec')
    $null = Wait-UI 'Tool Call Log (211)'
    Click-Button -AutomationId 'tc-log-status-failed'
    $null = Wait-UI 'Tool Call Log (6)'
    Wait-LogRow 3 'git status qa-rank-zero'
    Wait-LogRow 4 'git status qa-rank-untimed'
    Wait-LogRow 5 'git status qa-rank-invalid'
    Click-Button -AutomationId 'tc-log-row-3'
    $null = Wait-UI '0ms'
    Click-Button -AutomationId 'tc-log-status-all'
    $null = Wait-UI 'Tool Call Log (211)'
    Wait-LogRow 0 'git status qa-rank-slowest'
    Move-LogTo 100
    Wait-LogRow 99 'git status qa-rank-084' -Status Completed
    Wait-LogRow 100 'git status qa-rank-097' -Status Completed
    Move-LogTo 201
    Wait-LogRow 199 'git status qa-rank-promoted' -Status Completed
    Wait-LogRow 200 'git status qa-rank-190' -Status Completed
    $updateFile = Join-Path $env:AITM_HOME 'slowest-update.jsonl'
    $ingest = Start-Process -FilePath (Join-Path $Package 'aitm.exe') -ArgumentList 'tool-calls', '--ingest' `
        -RedirectStandardInput $updateFile -NoNewWindow -Wait -PassThru
    if ($ingest.ExitCode -ne 0) { throw "Could not ingest the updated duration and new call (exit $($ingest.ExitCode))." }
    $null = Wait-UI 'Tool Call Log (212)'
    Wait-LogRow 201 'git status qa-rank-190' -Status Completed
    Send-LogKey 0x24 # Home
    Wait-LogRow 0 'git status qa-rank-slowest'
    Wait-LogRow 1 'git status qa-rank-promoted'
    Wait-LogRow 2 'git status qa-rank-added'
    Send-LogKey 0x23 # End
    Wait-LogRow 211 'git status qa-rank-invalid' -Status Failed
    Send-LogKey 0x24
    Wait-LogRow 0 'git status qa-rank-slowest'

    Open-CommandOrigin
    Click-Button -AutomationId 'chat-activity'
    Click-Button -AutomationId 'session-tool-calls-toggle'
    $null = Wait-UI -AutomationId 'session-tc-chip-0'
    Click-Button -AutomationId 'session-tool-calls-open-global'
    $null = Wait-UI 'Tool Call Log (216)'
    Wait-LogRow 0 'echo git status qa-control'
    Wait-LogRow 1 'git status qa-prior-status'
    Wait-LogRow 3 'git status qa-rank-slowest'
    Click-Button -AutomationId 'tc-log-reset'
    $null = Wait-UI 'Tool Call Log (218)'
    Wait-LogRow 0 'echo git status qa-control'
    Click-Button -AutomationId 'tc-win-1h'
    Click-Button -AutomationId 'tc-layout-stats'
    Click-Button -AutomationId 'tc-stats-tab-command'
    Click-Button 'git diff' -AutomationId 'tc-command-git diff'
    $null = Wait-UI "Command: git diff $dot Prior period $clear" -AutomationId 'tc-log-pill-command'
    $null = Wait-UI 'Tool Call Log (2)'
    Wait-LogRow 0 'git diff qa-prior-new'
    Click-Button -AutomationId 'tc-log-sort-slowest'
    Wait-LogRow 0 'git diff qa-prior-slow'
    Click-Button -AutomationId 'tc-win-24h'
    $null = Wait-UI "Command: git diff $clear" -AutomationId 'tc-log-pill-command'
    Wait-LogRow 0 'git diff qa-prior-slow'
    Write-Output 'The packaged Log ranked all filtered calls, surfaced the 62-second call, preserved ties, zero and untimed order, and passed live reranking, paging, session navigation, reset and prior/current scopes.'
    return
}

if ($Action -in 'CommandTriage', 'CommandMean') {
    . (Join-Path $PSScriptRoot 'windows-command-qa.ps1')
    $commandNames = if ($Action -eq 'CommandMean') {
        'cargo build', 'cargo check', 'cargo clippy', 'echo', 'git diff', 'git status', 'npm run'
    } else {
        'cargo build', 'cargo check', 'cargo test', 'echo', 'git diff', 'git log', 'git show',
            'git status', 'npm run', 'pytest'
    }
    $commandIds = $commandNames | ForEach-Object { "tc-command-$_" }
    $idConditions = $commandIds | ForEach-Object {
        [System.Windows.Automation.PropertyCondition]::new(
            [System.Windows.Automation.AutomationElement]::AutomationIdProperty, $_)
    }
    $commandRows = [System.Windows.Automation.OrCondition]::new([System.Windows.Automation.Condition[]]$idConditions)
    $commandCache = [System.Windows.Automation.CacheRequest]::new()
    $commandCache.TreeScope = [System.Windows.Automation.TreeScope]::Element
    $commandCache.AutomationElementMode = [System.Windows.Automation.AutomationElementMode]::None
    $commandCache.Add([System.Windows.Automation.AutomationElement]::AutomationIdProperty)
    $commandCache.Add([System.Windows.Automation.AutomationElement]::BoundingRectangleProperty)

    function Assert-CommandOrder([string[]]$Expected) {
        Wait-CommandOrder -Expected $Expected -ReadSample {
            $process = Get-TestDesktop | Select-Object -First 1
            $handle = $process.MainWindowHandle
            if (!$handle -or $handle -eq [IntPtr]::Zero) {
                return @{ Problem = 'The packaged desktop window is unavailable.' }
            }
            try {
                $window = [System.Windows.Automation.AutomationElement]::FromHandle($handle)
                if ($null -eq $window) { return @{ Problem = 'UI Automation could not find the packaged desktop window.' } }
                $request = $commandCache.Activate()
                try {
                    $elements = @($window.FindAll([System.Windows.Automation.TreeScope]::Descendants, $commandRows))
                } finally {
                    $request.Dispose()
                }
                Read-CommandOrderSample -Elements $elements -CommandIds $commandIds
            } catch [System.Windows.Automation.ElementNotAvailableException] {
                return @{ Problem = 'UI Automation invalidated the command table during capture.' }
            }
        }
    }

    function Search-Commands([string]$Value) {
        $field = Wait-UI -AutomationId 'tc-search' -Editable
        $valuePattern = $field.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern)
        $valuePattern.SetValue($Value)
    }

    $down = [char]0x2193
    $dot = [char]0x00B7
    $arrow = [char]0x25BE
    $clear = [char]0x2715
}

if ($Action -eq 'CommandMean') {
    $calls = @('cargo check', 'git status', 'cargo build', 'cargo clippy', 'echo', 'npm run', 'git diff')
    $total = @('cargo check', 'git status', 'cargo build', 'cargo clippy', 'npm run', 'git diff', 'echo')
    $mean = @('git status', 'cargo check', 'cargo build', 'cargo clippy', 'npm run', 'git diff', 'echo')
    $lifetime = @('git diff', 'git status', 'cargo build', 'cargo clippy', 'cargo check', 'npm run', 'echo')
    $failures = @('git status', 'cargo build', 'git diff')

    Click-Button -AutomationId 'Tool Calls'
    Click-Button -AutomationId 'tc-layout-stats'
    Click-Button -AutomationId 'tc-win-all'
    Click-Button -AutomationId 'tc-source-toggle'
    Click-Button 'Codex' -AutomationId 'tc-source-opt-Codex'
    $null = Wait-UI "Source: Codex $arrow" -AutomationId 'tc-source-toggle'
    Click-Button -AutomationId 'tc-stats-tab-model'
    $null = Wait-UI "command-model $dot 18" -AutomationId 'tc-stat-model-0'
    Click-Button -AutomationId 'tc-win-1h'
    Click-Button "command-model $dot 14" -AutomationId 'tc-stat-model-0'
    $null = Wait-UI "Model: command-model $clear" -AutomationId 'tc-log-pill-model'
    Click-Button -AutomationId 'tc-layout-stats'
    Click-Button -AutomationId 'tc-stats-tab-command'
    $null = Wait-UI "Calls $down" -AutomationId 'tc-command-sort-calls'
    Assert-CommandOrder $calls
    Click-Button 'Total elapsed' -AutomationId 'tc-command-sort-total'
    $null = Wait-UI "Total elapsed $down" -AutomationId 'tc-command-sort-total'
    Assert-CommandOrder $total
    Click-Button 'Mean elapsed' -AutomationId 'tc-command-sort-mean'
    $null = Wait-UI "Mean elapsed $down" -AutomationId 'tc-command-sort-mean'
    Assert-CommandOrder $mean
    foreach ($label in '9.0s', '16.0s', '2.0s', '6.0s', '3.0s', '31.0s', '0ms', '1/2', '8/8', '0/1') {
        $null = Wait-UI $label
    }
    Write-Output "1h calls [$($calls -join ', ')], total [$($total -join ', ')], mean [$($mean -join ', ')]."
    Write-Output 'The 1h table retained current and prior elapsed values, incomplete 1/2 timing, 8/8 timing, measured 0ms and untimed 0/1.'

    Click-Button -AutomationId 'tc-win-all'
    Assert-CommandOrder $lifetime
    $null = Wait-UI "Mean elapsed $down" -AutomationId 'tc-command-sort-mean'
    foreach ($label in '22.0s', '2.4s', '9/9') { $null = Wait-UI $label }
    Write-Output "Lifetime mean [$($lifetime -join ', ')], with cargo check at 22.0s total, 2.4s mean and 9/9 timed."
    Click-Button -AutomationId 'tc-win-1h'
    Assert-CommandOrder $mean
    Click-Button -AutomationId 'tc-command-sort-total'
    Assert-CommandOrder $total
    Click-Button -AutomationId 'tc-command-sort-calls'
    Assert-CommandOrder $calls
    Click-Button -AutomationId 'tc-command-sort-mean'
    Search-Commands 'cargo'
    Assert-CommandOrder @('cargo check', 'cargo build', 'cargo clippy')
    Click-Button -AutomationId 'tc-command-failures-only'
    Assert-CommandOrder @('cargo build')
    Click-Button -AutomationId 'tc-command-sort-total'
    Assert-CommandOrder @('cargo build')
    Click-Button -AutomationId 'tc-command-sort-mean'
    Search-Commands 'exec'
    Assert-CommandOrder $failures

    Click-Button -AutomationId 'tc-command-git diff'
    $null = Wait-UI "Command: git diff $dot Prior period $clear" -AutomationId 'tc-log-pill-command'
    $null = Wait-UI 'Tool Call Log (1)'
    $null = Wait-UI "exec_command $dot git diff qa-prior-only" -AutomationId 'tc-log-row-0' -Prefix
    Click-Button "Command: git diff $dot Prior period $clear" -AutomationId 'tc-log-pill-command'
    $null = Wait-UI 'Tool Call Log (14)'
    Click-Button 'Stats' -AutomationId 'tc-layout-stats'
    $null = Wait-UI "Mean elapsed $down" -AutomationId 'tc-command-sort-mean'
    Assert-CommandOrder $failures

    Click-Button -AutomationId 'tc-command-git status'
    $null = Wait-UI "Source: Codex $arrow" -AutomationId 'tc-source-toggle'
    $null = Wait-UI "Model: command-model $clear" -AutomationId 'tc-log-pill-model'
    $null = Wait-UI "Command: git status $clear" -AutomationId 'tc-log-pill-command'
    $null = Wait-UI 'Tool Call Log (1)'
    $null = Wait-UI "exec_command $dot git status qa-timed" -AutomationId 'tc-log-row-0' -Prefix
    Click-Button 'Failed commands' -AutomationId 'tc-command-outcome'
    $null = Wait-UI 'Tool Call Log (2)'
    $field = Wait-UI -AutomationId 'tc-search' -Editable
    if ($field.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern).Current.Value -ne 'exec') {
        throw 'The command Log lost its search filter.'
    }
    $null = Wait-UI "exec_command $dot git status qa-timed" -AutomationId 'tc-log-row-0' -Prefix
    $null = Wait-UI "exec_command $dot git status qa-untimed" -AutomationId 'tc-log-row-1' -Prefix
    Click-Button -AutomationId 'tc-log-row-0'
    $null = Wait-UI '9.00s (9000ms)'
    Open-CommandOrigin
    Click-Button 'Close' -AutomationId 'dismiss'
    $null = Wait-UI "Command: git status $clear" -AutomationId 'tc-log-pill-command'
    $null = Wait-UI "exec_command $dot git status qa-timed $dot QA Command Session $dot Failed" -AutomationId 'tc-log-row-0' -ExactButton
    Write-Output 'One-click mean ranking passed both tie breaks, zero before prior-only before fully untimed, sort changes, source/model/search/failures-only retention, exact current/prior Log and originating Session Detail.'
    return
}

if ($Action -eq 'CommandTriage') {
    $ranked = @('git status', 'npm run', 'cargo build', 'cargo check', 'git diff')
    Click-Button -AutomationId 'Tool Calls'
    Click-Button 'Stats' -AutomationId 'tc-layout-stats'
    $null = Wait-UI 'By Tool (' -AutomationId 'tc-stats-tab-tool' -Prefix
    Click-Button 'All' -AutomationId 'tc-win-all'
    Click-Button "Source: All $arrow" -AutomationId 'tc-source-toggle'
    Click-Button 'Codex' -AutomationId 'tc-source-opt-Codex'
    $null = Wait-UI "Source: Codex $arrow" -AutomationId 'tc-source-toggle'
    # Confirm the Codex model table and then the separate 1h result.
    Click-Button 'By Model (2)' -AutomationId 'tc-stats-tab-model'
    $null = Wait-UI "command-model $dot 23" -AutomationId 'tc-stat-model-0'
    Click-Button '1h' -AutomationId 'tc-win-1h'
    Click-Button "command-model $dot 14" -AutomationId 'tc-stat-model-0'
    $null = Wait-UI "Model: command-model $clear" -AutomationId 'tc-log-pill-model'
    Write-Output 'Confirmed the Codex source and the 14-call model in the 1h window.'
    Click-Button 'Stats' -AutomationId 'tc-layout-stats'
    Click-Button -AutomationId 'tc-stats-tab-command'
    Search-Commands 'exec'
    Assert-CommandOrder @('cargo test', 'git status', 'npm run', 'cargo build', 'cargo check', 'echo', 'git diff')
    Click-Button 'Failed' -AutomationId 'tc-command-sort-failed'
    $null = Wait-UI "Failed $down" -AutomationId 'tc-command-sort-failed'
    Assert-CommandOrder ($ranked + @('cargo test', 'echo'))
    $null = Wait-UI '0/8'
    Click-Button -AutomationId 'tc-command-failures-only'
    Assert-CommandOrder $ranked

    Click-Button -AutomationId 'tc-win-all'
    Assert-CommandOrder @('pytest', 'npm run', 'git status', 'cargo build', 'cargo check', 'git diff')
    Click-Button -AutomationId 'tc-win-1h'
    Assert-CommandOrder $ranked
    Search-Commands 'cargo test'
    $null = Wait-UI 'No commands with observed failures match the selected scope.'
    Click-Button -AutomationId 'tc-command-failures-only'
    Assert-CommandOrder @('cargo test')
    Search-Commands 'exec'
    Assert-CommandOrder ($ranked + @('cargo test', 'echo'))
    Click-Button -AutomationId 'tc-command-failures-only'
    Assert-CommandOrder $ranked

    Click-Button -AutomationId 'tc-command-git diff'
    $null = Wait-UI "Command: git diff $dot Prior period $clear" -AutomationId 'tc-log-pill-command'
    $null = Wait-UI 'Tool Call Log (1)'
    $null = Wait-UI "exec_command $dot git diff qa-prior-failure $dot QA Command Session $dot Interrupted" -AutomationId 'tc-log-row-0'
    Click-Button -AutomationId 'tc-log-status-failed'
    $null = Wait-UI 'No tool calls match the active filters.'
    Click-Button -AutomationId 'tc-log-status-interrupted'
    $null = Wait-UI 'Tool Call Log (1)'
    $null = Wait-UI "exec_command $dot git diff qa-prior-failure $dot QA Command Session $dot Interrupted" -AutomationId 'tc-log-row-0'
    Click-Button -AutomationId 'tc-log-status-unknown'
    $null = Wait-UI 'No tool calls match the active filters.'
    Click-Button -AutomationId 'tc-log-reset'
    Click-Button -AutomationId 'tc-layout-stats'
    Assert-CommandOrder @('git status', 'npm run', 'cargo build', 'cargo check', 'git log', 'git show', 'git diff', 'cargo test', 'echo')
    Write-Output 'The packaged desktop sorted by current failures, prior failures and command name after one click. Failures only hid healthy and unknown rows, retained prior-only failures, applied to lifetime totals in All, preserved source, model and search, and cleared through the toggle and Reset. The prior-only row opened its matching call under the existing Log status rules.'
    return
}

if ($Action -eq 'UsageComparison') {
    $dot = [char]0x00B7
    $dash = [char]0x2013
    function Set-DateRange([string]$Start, [string]$End) {
        Click-Button 'Custom'
        foreach ($name in 'Start date', 'End date') {
            $field = Wait-UI $name -Editable
            $value = $field.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern)
            $value.SetValue($(if ($name -eq 'Start date') { $Start } else { $End }))
        }
        Click-Button 'Apply'
        $null = Wait-UI "$Start $dash $End"
    }

    Click-Button 'Usage'
    Click-Button 'Models'
    Click-Button 'Export report' -AutomationId 'usage-export'
    $null = Wait-UI 'CSV'
    $null = Wait-UI 'JSON'
    Click-Button 'Done' -AutomationId 'usage-menu-done'
    Set-DateRange '2026-12-10' '2026-12-11'
    Click-Button 'Compare previous'
    foreach ($label in "2026-12-10 $dash 2026-12-11", "2026-12-08 $dash 2026-12-09", '330', '300', '+30',
            "gpt-5 $dot openai $dot Token change +80",
            "gpt-5-mini $dot openai $dot Token change -130",
            "gpt-5-nano $dot openai $dot Token change +80") {
        $null = Wait-UI $label
    }
    Write-Output 'The selected Dec 10-11 remained active. One comparison action gave 330 vs 300 (+30) and model changes +80, -130 and +80, with zero date edits or manual calculations after activation.'

    Set-DateRange '2026-12-13' '2026-12-13'
    foreach ($label in "2026-12-12 $dash 2026-12-12", '75', '72', '+3',
            "qa-shared-model $dot unknown $dot Token change +18",
            "gpt-5-legacy $dot openai $dot Previous only $dot Token change -40") {
        $null = Wait-UI $label
    }
    Click-Button "Filter $dot Provider" -AutomationId 'usage-filter-Providers'
    $null = Wait-UI 'Done' -AutomationId 'usage-menu-done'
    Click-Button 'openai' -AutomationIdPrefix 'usage-choice-'
    $null = Wait-UI "Filter $dot Provider $dot 1" -AutomationId 'usage-filter-Providers'
    foreach ($label in '45', '60', '-15', "qa-shared-model $dot openai $dot Token change +25") {
        $null = Wait-UI $label
    }
    Write-Output 'The same-day comparison and provider filter passed.'
    Click-Button "Filter $dot Model" -AutomationId 'usage-filter-Models'
    $null = Wait-UI 'Done' -AutomationId 'usage-menu-done'
    Click-Button "qa-shared-model $dot openai" -AutomationIdPrefix 'usage-choice-'
    $null = Wait-UI "Filter $dot Model $dot 1" -AutomationId 'usage-filter-Models'
    foreach ($label in '45', '20', '+25', "qa-shared-model $dot openai $dot Token change +25") {
        $null = Wait-UI $label
    }
    Click-Button "qa-shared-model $dot openai" -AutomationIdPrefix 'usage-choice-'
    $null = Wait-UI "Filter $dot Model" -AutomationId 'usage-filter-Models'
    $null = Wait-UI '-15'
    Set-DateRange '2026-12-03' '2026-12-03'
    $null = Wait-UI 'No token counts observed in either period. Undated records are excluded.'
    Click-Button 'All'
    $null = Wait-UI 'Choose a period with a start and end date to compare.'
    Click-Button 'Hide comparison'
    $null = Wait-UI 'Compare previous'
    Write-Output 'The same-day comparison retained a prior-only model, separated the same model name across providers, recalculated provider and model filters, and explained both a bounded empty range and All.'

    # Stay in Usage and exercise three checks against the same desktop account.
    Click-Button 'Subscriptions' -AutomationId 'usage-Subscriptions'
    $check = 'Refresh Codex'
    $codex = "OpenAI $dot Codex $dot"
    $null = Wait-UI $check -AutomationId 'quota-check-Codex' -ExactButton
    $now = [DateTimeOffset]::UtcNow.ToUnixTimeSeconds()
    $limits = @{
        rateLimits = @{
            primary = @{windowDurationMins=300; usedPercent=63; resetsAt=($now+5)}
            secondary = @{windowDurationMins=10080; usedPercent=41; resetsAt=($now+172800)}
        }
        rateLimitResetCredits = @{
            availableCount=1
            credits=@(@{status='available'; resetType='normal'; expiresAt=($now+2)})
        }
    }
    function Check-Limits($Response) {
        $Response | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath $env:TEST_SUBSCRIPTION_FILE -Encoding Ascii
        Click-Button $check -AutomationId 'quota-check-Codex'
    }
    Check-Limits $limits
    $null = Wait-UI "$codex 5h 63.0% used 37.0% left" -AutomationId 'quota-win-Codex-0' -Prefix
    $null = Wait-UI "$codex Weekly 41.0% used 59.0% left" -AutomationId 'quota-win-Codex-1' -Prefix
    Click-Button 'Details (1)' -AutomationId 'quota-credits-Codex'
    $null = Wait-UI 'normal'
    while ([DateTimeOffset]::UtcNow.ToUnixTimeSeconds() -le $limits.rateLimits.primary.resetsAt) {
        Start-Sleep -Milliseconds 200
    }
    Check-Limits @{request_error=$true}
    $null = Wait-UI 'Provider request failed. Check again.'
    # A failed check retains the last measurement but cannot report current remaining quota.
    $elapsed = Wait-UI "$codex 5h 63.0% used " -AutomationId 'quota-win-Codex-0' -Prefix
    $weekly = Wait-UI "$codex Weekly 41.0% used " -AutomationId 'quota-win-Codex-1' -Prefix
    if ($elapsed.Current.Name -notlike '* Elapsed' -or $weekly.Current.Name -notlike '* Stale') {
        throw 'Expected elapsed 5h and stale weekly measurements.'
    }
    if ($elapsed.Current.Name -like '*% left*' -or $weekly.Current.Name -like '*% left*') {
        throw 'Unverified usage must not announce a remaining percentage.'
    }
    $limits.rateLimits.primary.usedPercent = 0
    $limits.rateLimits.primary.resetsAt += 18000
    $limits.rateLimitResetCredits.availableCount = 0
    Check-Limits $limits
    $null = Wait-UI "$codex 5h 0.0% used 100.0% left" -AutomationId 'quota-win-Codex-0' -Prefix
    $weekly = Wait-UI "$codex Weekly 41.0% used 59.0% left" -AutomationId 'quota-win-Codex-1' -Prefix
    if ($weekly.Current.Name -like '* Stale') { throw 'Expected a fresh weekly measurement.' }
    Write-Output 'Packaged desktop showed Codex 63/37, request failure with elapsed 5h and stale weekly 41/59, then measured 0/100 and fresh weekly 41/59.'
    return
}

if ($Action -eq 'Preview') {
    $regularDesktop = Get-TestDesktop | Select-Object -First 1
    if ($null -eq $regularDesktop) { throw 'Start the regular packaged desktop before the preview.' }
    $outsidePackage = Split-Path -Parent $Package
    $env:TEMP = Join-Path $outsidePackage 'preview temp [literal]'
    $env:TMP = $env:TEMP
    $null = [IO.Directory]::CreateDirectory($env:TEMP)
    $sentinel = Join-Path $env:TEMP 'keep.txt'
    [IO.File]::WriteAllText($sentinel, 'unrelated')
    $env:AITM_TEST_PREVIEW_LAUNCHER = Join-Path $Package 'Preview AITM Monitor.cmd'
    $launcherInfo = [Diagnostics.ProcessStartInfo]::new($env:ComSpec, '/d /s /v:off /c ""%AITM_TEST_PREVIEW_LAUNCHER%""')
    $launcherInfo.WorkingDirectory = $outsidePackage
    $launcherInfo.UseShellExecute = $false
    $launcherInfo.RedirectStandardInput = $true
    $launcherInfo.RedirectStandardOutput = $true
    $launcherInfo.RedirectStandardError = $true
    $launcher = [Diagnostics.Process]::Start($launcherInfo)
    $launcher.StandardInput.Close()
    $launcherOutput = $launcher.StandardOutput.ReadToEndAsync()
    $launcherError = $launcher.StandardError.ReadToEndAsync()
    $preview = $null
    try {
        $timer = [Diagnostics.Stopwatch]::StartNew()
        do {
            $preview = Get-TestDesktop | Where-Object { $_.Id -ne $regularDesktop.Id } | Select-Object -First 1
            if ($preview -or $launcher.HasExited) { break }
            Start-Sleep -Milliseconds 150
        } while ($timer.Elapsed.TotalSeconds -lt 35)
        if (!$preview) { throw 'The preview launcher did not start a separate packaged desktop.' }
        $previewDesktopId = $preview.Id
        Click-Button 'Session Explorer'
        Click-Button -AutomationId 'filter-all'
        foreach ($title in 'Fix login error', 'News digest bot', 'Test hardening', 'Migration review', `
                'Research gathering', 'Market research', 'Draft docs', 'Code review', 'Competitor analysis') {
            $null = Wait-UI "$title " -Prefix
        }
        Write-Output 'The bundled preview showed all nine sample sessions in Explorer from a path with spaces.'
        $profiles = @(Get-ChildItem -LiteralPath $env:TEMP -Directory -Filter 'aitm-preview-*')
        if ($profiles.Count -ne 1 -or !(Test-Path -LiteralPath (Join-Path $profiles[0].FullName 'events.sqlite3'))) {
            throw 'The preview must use one new temporary session database.'
        }
        $desktopInfo = Get-CimInstance Win32_Process -Filter "ProcessId = $previewDesktopId"
        $supervisor = $desktopInfo.ParentProcessId
        $expected = @('aitm-daemon.exe', 'aitm-desktop.exe', 'aitm.exe')
        $owned = @(Get-CimInstance Win32_Process -Filter "ParentProcessId = $supervisor" |
            Where-Object { $_.Name -in $expected })
        $missing = @($expected | Where-Object { $_ -notin $owned.Name })
        if ($owned.Count -ne $expected.Count -or $missing.Count) {
            throw "Expected the preview supervisor $supervisor to own one collector, desktop, and sample feed. Found $($owned.Name -join ', ')."
        }
        $preview.Refresh()
        if (!$preview.CloseMainWindow() -or !$launcher.WaitForExit(15000) -or $launcher.ExitCode -ne 0) {
            throw 'Closing the preview window did not stop its launcher successfully.'
        }
        foreach ($process in $owned) {
            $remaining = Get-CimInstance Win32_Process -Filter "ProcessId = $($process.ProcessId)"
            if ($remaining -and $remaining.CreationDate -eq $process.CreationDate) {
                throw "The preview left $($process.Name) running."
            }
        }
        if ((Test-Path -LiteralPath $profiles[0].FullName) -or $regularDesktop.HasExited -or
            [IO.File]::ReadAllText($sentinel) -ne 'unrelated') {
            throw 'Preview cleanup must remove its profile and leave the regular desktop and unrelated data intact.'
        }
        Write-Output 'Closing the preview removed its processes and temporary profile while the regular desktop stayed running.'
    } catch {
        if ($launcher.HasExited) {
            [Console]::Error.WriteLine("Preview launcher exit code $($launcher.ExitCode).")
            foreach ($stream in $launcherOutput, $launcherError) {
                if ($stream.Wait(1000)) { [Console]::Error.WriteLine($stream.Result) }
            }
        }
        throw
    } finally {
        if ($preview -and !$preview.HasExited) { Stop-TestDesktop }
        $null = $launcher.WaitForExit(35000)
    }
    return
}

if ($Action -eq 'Register') {
    Assert-CleanSlot
    if ($ExtensionId -cnotmatch '^[a-p]{32}$') { throw 'Expected a Chrome extension ID.' }
    # The desktop stays running after this helper exits. Start it without
    # attaching the Node caller's captured output pipes to the launcher.
    Start-Process -FilePath (Join-Path $Package 'Start AITM.cmd') -WorkingDirectory $Package
    Click-Button 'Skip for now'
    Click-Button 'Settings'
    Click-Button 'Connections'
    Click-Button 'How to Connect Chrome'
    $field = Wait-UI 'Chrome extension ID (32 chars)'
    $value = $field.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern)
    $value.SetValue($ExtensionId)
    Click-Button 'Register now'
    $null = Wait-UI 'Registered Chrome native bridge. Open or reload a chat tab in Chrome to verify.'
    $base = [Microsoft.Win32.RegistryKey]::OpenBaseKey('CurrentUser', 'Registry64')
    try {
        $key = $base.OpenSubKey($registryPath)
        if ($null -eq $key) { throw 'The desktop did not register the AITM native host under HKCU.' }
        try {
            if ($key.GetValueKind('') -ne [Microsoft.Win32.RegistryValueKind]::String) {
                throw 'The native host registry entry must be REG_SZ.'
            }
            $key.GetValue('')
        } finally { $key.Dispose() }
    } finally { $base.Dispose() }
} else {
    Click-Button 'Session Explorer'
    Click-Button -AutomationId 'filter-all'
    $null = Wait-UI "$SessionTitle " -Prefix
    Stop-TestDesktop
}
