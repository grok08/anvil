param(
    [int]$ProcessId,
    [string]$Action = "dump",
    [string]$Name = "",
    [string]$Out = "",
    [switch]$NameContains
)

$ErrorActionPreference = "Stop"
[Console]::OutputEncoding = New-Object System.Text.UTF8Encoding($false)
Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes
Add-Type -AssemblyName System.Drawing

if (-not ("AnvilReleaseUiaWin32" -as [type])) {
    Add-Type @"
using System;
using System.Runtime.InteropServices;
public static class AnvilReleaseUiaWin32 {
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr hWnd);
    [DllImport("user32.dll")] public static extern bool EnumWindows(EnumWindowsProc lpEnumFunc, IntPtr lParam);
    public delegate bool EnumWindowsProc(IntPtr hWnd, IntPtr lParam);
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint pid);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern int GetWindowTextW(IntPtr hWnd, System.Text.StringBuilder text, int maxCount);
    [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr hwnd, IntPtr hdcBlt, uint nFlags);
    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int Left; public int Top; public int Right; public int Bottom; }
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr hWnd, out RECT rect);
    [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
}
"@
}

function Get-WindowTitle([IntPtr]$hWnd) {
    $builder = New-Object System.Text.StringBuilder 512
    [void][AnvilReleaseUiaWin32]::GetWindowTextW($hWnd, $builder, 512)
    return $builder.ToString()
}

function Find-ProcessWindow([int]$targetProcessId) {
    $script:foundWindow = [IntPtr]::Zero
    $callback = [AnvilReleaseUiaWin32+EnumWindowsProc]{
        param([IntPtr]$hWnd, [IntPtr]$lParam)
        [uint32]$windowProcessId = 0
        [void][AnvilReleaseUiaWin32]::GetWindowThreadProcessId($hWnd, [ref]$windowProcessId)
        if ($windowProcessId -eq $targetProcessId -and [AnvilReleaseUiaWin32]::IsWindowVisible($hWnd)) {
            if ((Get-WindowTitle $hWnd) -eq "Anvil") {
                $script:foundWindow = $hWnd
                return $false
            }
        }
        return $true
    }
    [void][AnvilReleaseUiaWin32]::EnumWindows($callback, [IntPtr]::Zero)
    return $script:foundWindow
}

function Find-WindowWithRetry([int]$targetProcessId) {
    $deadline = (Get-Date).AddSeconds(6)
    while ((Get-Date) -lt $deadline) {
        $hwnd = Find-ProcessWindow $targetProcessId
        if ($hwnd -ne [IntPtr]::Zero) { return $hwnd }
        Start-Sleep -Milliseconds 100
    }
    return [IntPtr]::Zero
}

function Get-RootElement([IntPtr]$hwnd) {
    $deadline = (Get-Date).AddSeconds(5)
    while ((Get-Date) -lt $deadline) {
        try {
            $root = [System.Windows.Automation.AutomationElement]::FromHandle($hwnd)
            if ($null -ne $root) { return $root }
        } catch {
            # Provider may still be starting.
        }
        Start-Sleep -Milliseconds 100
    }
    return $null
}

function Get-Elements($root) {
    return $root.FindAll(
        [System.Windows.Automation.TreeScope]::Descendants,
        [System.Windows.Automation.Condition]::TrueCondition
    )
}

$hwnd = Find-WindowWithRetry $ProcessId
if ($hwnd -eq [IntPtr]::Zero) {
    [Console]::Error.WriteLine("Anvil window not found for process $ProcessId")
    exit 2
}

if ($Action -eq "screenshot") {
    if ([string]::IsNullOrEmpty($Out)) {
        [Console]::Error.WriteLine("screenshot requires -Out")
        exit 2
    }
    [void][AnvilReleaseUiaWin32]::SetProcessDPIAware()
    $rect = New-Object AnvilReleaseUiaWin32+RECT
    [void][AnvilReleaseUiaWin32]::GetWindowRect($hwnd, [ref]$rect)
    $width = [Math]::Max(1, $rect.Right - $rect.Left)
    $height = [Math]::Max(1, $rect.Bottom - $rect.Top)
    $bitmap = New-Object System.Drawing.Bitmap $width, $height
    $graphics = [System.Drawing.Graphics]::FromImage($bitmap)
    $hdc = $graphics.GetHdc()
    $ok = [AnvilReleaseUiaWin32]::PrintWindow($hwnd, $hdc, 2)
    if (-not $ok) {
        $ok = [AnvilReleaseUiaWin32]::PrintWindow($hwnd, $hdc, 0)
    }
    $graphics.ReleaseHdc($hdc)
    $graphics.Dispose()
    $bitmap.Save($Out, [System.Drawing.Imaging.ImageFormat]::Png)
    $bitmap.Dispose()
    Write-Output ("screenshot={0} printwindow={1} width={2} height={3}" -f $Out, $ok, $width, $height)
    exit 0
}

$root = Get-RootElement $hwnd
if ($null -eq $root) {
    [Console]::Error.WriteLine("AutomationElement.FromHandle returned null")
    exit 3
}

if ($Action -eq "dump") {
    $lines = New-Object System.Collections.Generic.List[string]
    $rootName = $root.Current.Name
    if ($null -eq $rootName) { $rootName = "" }
    $lines.Add(("Window`t{0}`tTrue`tFalse`tFalse" -f ($rootName -replace "[\t\r\n]+", " ")))
    $elements = Get-Elements $root
    foreach ($element in $elements) {
        try {
            $name = $element.Current.Name
            if ($null -eq $name) { $name = "" }
            $type = $element.Current.ControlType.ProgrammaticName
            if ($type) { $type = $type.Replace("ControlType.", "") }
            $enabled = [bool]$element.Current.IsEnabled
            $focusable = [bool]$element.Current.IsKeyboardFocusable
            $offscreen = [bool]$element.Current.IsOffscreen
            $clean = ($name -replace "[\t\r\n]+", " ")
            $lines.Add(("{0}`t{1}`t{2}`t{3}`t{4}" -f $type, $clean, $enabled, $focusable, $offscreen))
        } catch {
            # Transient node disappeared while reading the provider.
        }
    }
    if (-not [string]::IsNullOrEmpty($Out)) {
        [System.IO.File]::WriteAllLines($Out, $lines, (New-Object System.Text.UTF8Encoding($false)))
    } else {
        foreach ($line in $lines) { Write-Output $line }
    }
    exit 0
}

if ($Action -eq "invoke") {
    if ([string]::IsNullOrEmpty($Name)) {
        [Console]::Error.WriteLine("invoke requires -Name")
        exit 2
    }
    $elements = Get-Elements $root
    $exact = $null
    $partial = $null
    foreach ($element in $elements) {
        try {
            $currentName = [string]$element.Current.Name
            if (-not $element.Current.IsEnabled) { continue }
            $matches = if ($NameContains) { $currentName.Contains($Name) } else { $currentName -eq $Name }
            if (-not $matches) { continue }
            if ($currentName -eq $Name) {
                $exact = $element
                break
            }
            if ($null -eq $partial) { $partial = $element }
        } catch {
            # Transient node.
        }
    }
    $target = if ($null -ne $exact) { $exact } else { $partial }
    if ($null -eq $target) {
        [Console]::Error.WriteLine("No enabled element matched '$Name'")
        exit 4
    }
    $invoked = $false
    try {
        $pattern = $target.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern)
        $pattern.Invoke()
        $invoked = $true
    } catch {
        $invoked = $false
    }
    if (-not $invoked) {
        try {
            $legacy = $target.GetCurrentPattern([System.Windows.Automation.LegacyIAccessiblePattern]::Pattern)
            $legacy.DoDefaultAction()
            $invoked = $true
        } catch {
            $invoked = $false
        }
    }
    if (-not $invoked) {
        try {
            $selection = $target.GetCurrentPattern([System.Windows.Automation.SelectionItemPattern]::Pattern)
            $selection.Select()
            $invoked = $true
        } catch {
            $invoked = $false
        }
    }
    if (-not $invoked) {
        try {
            $toggle = $target.GetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern)
            $toggle.Toggle()
            $invoked = $true
        } catch {
            $invoked = $false
        }
    }
    if (-not $invoked) {
        try {
            $expand = $target.GetCurrentPattern([System.Windows.Automation.ExpandCollapsePattern]::Pattern)
            $expand.Expand()
            $invoked = $true
        } catch {
            $invoked = $false
        }
    }
    if (-not $invoked) {
        $supported = @()
        foreach ($p in $target.GetSupportedPatterns()) {
            $supported += $p.ProgrammaticName
        }
        [Console]::Error.WriteLine("Matched element has no invokable pattern: $($target.Current.Name); type=$($target.Current.ControlType.ProgrammaticName); patterns=$($supported -join ',')")
        exit 5
    }
    Write-Output ("invoked={0}" -f $target.Current.Name)
    exit 0
}

[Console]::Error.WriteLine("Unknown action '$Action'")
exit 2
