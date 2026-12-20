# Unique AutomationId patterns in Phoenix's main window, numbers masked (no names, no text): structure only
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes
Add-Type @"
using System; using System.Runtime.InteropServices;
public static class D { [DllImport("user32.dll")] public static extern bool SetProcessDpiAwarenessContext(IntPtr v); }
"@
[D]::SetProcessDpiAwarenessContext([IntPtr](-4)) | Out-Null
$p = Get-Process Discord | Where-Object { $_.Path -like '*phoenix-2*' -and $_.MainWindowHandle -ne 0 } | Select-Object -First 1
$root = [System.Windows.Automation.AutomationElement]::FromHandle($p.MainWindowHandle)
$all = $root.FindAll([System.Windows.Automation.TreeScope]::Descendants, [System.Windows.Automation.Condition]::TrueCondition)
$seen = @{}
foreach ($e in $all) {
    $id = $e.Current.AutomationId
    if (-not $id) { continue }
    $sel = ''
    try { $sp = $e.GetCurrentPattern([System.Windows.Automation.SelectionItemPattern]::Pattern); if ($sp.Current.IsSelected) { $sel = ' SELECTED' } } catch {}
    $m = ($id -replace '\d{15,}', '<id>' -replace '\d+', '<n>') + $sel
    $seen[$m] = 1 + [int]$seen[$m]
}
"$($all.Count) elements"
$seen.GetEnumerator() | Sort-Object Name | ForEach-Object { "{0,4} {1}" -f $_.Value, $_.Name }
