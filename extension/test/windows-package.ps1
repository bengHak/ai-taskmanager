param(
    [Parameter(Mandatory)][ValidateSet('RequireClean', 'Register', 'Session', 'Cleanup')][string]$Action,
    [Parameter(Mandatory)][string]$Package,
    [string]$ExtensionId,
    [string]$SessionTitle
)

$ErrorActionPreference = 'Stop'
trap {
    [Console]::Error.WriteLine($_.ScriptStackTrace)
    throw
}
$registryPath = 'Software\Google\Chrome\NativeMessagingHosts\org.aitm.bridge'
$manifest = Join-Path $env:LOCALAPPDATA 'AITM\NativeMessagingHosts\org.aitm.bridge.json'
$desktopExe = Join-Path $Package 'aitm-desktop.exe'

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
        Where-Object { $_.Path -eq $desktopExe }
}

function Stop-TestDesktop {
    foreach ($process in Get-TestDesktop) {
        $process.Kill()
        if (!$process.WaitForExit(10000)) { throw 'Packaged desktop did not stop.' }
    }
}

if ($Action -eq 'RequireClean') {
    Assert-CleanSlot
    return
}

if ($Action -eq 'Cleanup') {
    try { Stop-TestDesktop } finally {
        $base = [Microsoft.Win32.RegistryKey]::OpenBaseKey('CurrentUser', 'Registry64')
        try {
            $key = $base.OpenSubKey($registryPath)
            if ($null -ne $key) {
                try {
                    $registeredPath = $key.GetValue('')
                    if ($registeredPath -isnot [string] -or
                        [IO.Path]::GetFullPath($registeredPath) -ne $manifest -or
                        $key.ValueCount -ne 1 -or $key.SubKeyCount -ne 0) {
                        throw 'The registration slot no longer contains only this test registration. It was preserved.'
                    }
                } finally { $key.Dispose() }
                $base.DeleteSubKey($registryPath)
            }
        } finally { $base.Dispose() }
        Assert-CleanSlot
    }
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

function Wait-UI([string]$Label, [switch]$Prefix) {
    $condition = if ($Prefix) {
        [System.Windows.Automation.PropertyCondition]::new(
            [System.Windows.Automation.AutomationElement]::ControlTypeProperty,
            [System.Windows.Automation.ControlType]::Button)
    } else {
        [System.Windows.Automation.PropertyCondition]::new(
            [System.Windows.Automation.AutomationElement]::NameProperty, $Label)
    }
    $scope = [System.Windows.Automation.TreeScope]::Descendants
    $timer = [Diagnostics.Stopwatch]::StartNew()
    do {
        $process = Get-TestDesktop | Select-Object -First 1
        if ($null -ne $process -and $process.MainWindowHandle -ne [IntPtr]::Zero) {
            try {
                $window = [System.Windows.Automation.AutomationElement]::FromHandle($process.MainWindowHandle)
                if ($null -ne $window -and $Prefix) {
                    foreach ($button in $window.FindAll($scope, $condition)) {
                        if (([string]$button.Current.Name).StartsWith($Label, [StringComparison]::Ordinal)) {
                            return $button
                        }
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
    throw "Could not find '$Label' in the packaged desktop via UI Automation (Windows session $session)."
}

function Click-Button([string]$Label) {
    $element = Wait-UI $Label
    $pattern = $null
    if ($element.TryGetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern, [ref]$pattern)) {
        $pattern.Invoke()
    } else {
        # AccessKit leaves InvokePattern off selected and expandable controls.
        # Target the desktop window directly using the button's UIA bounds.
        $rect = $element.Current.BoundingRectangle
        if ($rect.IsEmpty) { throw "No bounds for '$Label'." }
        $process = Get-TestDesktop | Select-Object -First 1
        [WindowClick]::At($process.MainWindowHandle, ($rect.X + $rect.Width / 2), ($rect.Y + $rect.Height / 2))
    }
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
    Click-Button 'Explorer'
    $null = Wait-UI "$SessionTitle " -Prefix
    Stop-TestDesktop
}
