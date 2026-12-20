Add-Type -AssemblyName UIAutomationClient,UIAutomationTypes
Add-Type @"
using System; using System.Runtime.InteropServices;
public class U { [DllImport("user32.dll")] public static extern IntPtr PostMessageW(IntPtr h,uint m,IntPtr w,IntPtr l); }
"@
$proc = Get-Process Discord | Where-Object { $_.MainWindowHandle -ne 0 } | Sort-Object WorkingSet64 -Descending | Select-Object -First 1
$hwnd = $proc.MainWindowHandle
$root = [System.Windows.Automation.AutomationElement]::FromHandle($hwnd)
$rr = $root.Current.BoundingRectangle
$AE = [System.Windows.Automation.AutomationElement]
$TS = [System.Windows.Automation.TreeScope]::Descendants
$btnCond = New-Object System.Windows.Automation.PropertyCondition($AE::ControlTypeProperty, [System.Windows.Automation.ControlType]::Button)
$gear = $null
foreach ($b in $root.FindAll($TS, $btnCond)) { if ($b.Current.Name -eq 'User Settings') { $gear = $b; break } }
if (-not $gear) { Write-Output "no gear"; exit }
$r = $gear.Current.BoundingRectangle
$cx = [int]($r.X - $rr.X + $r.Width/2); $cy = [int]($r.Y - $rr.Y + $r.Height/2)
Write-Output "gear client=($cx,$cy)"
$l = [IntPtr](($cy -shl 16) -bor $cx)
[void][U]::PostMessageW($hwnd, 0x200, [IntPtr]0, $l)
[void][U]::PostMessageW($hwnd, 0x201, [IntPtr]1, $l)
[void][U]::PostMessageW($hwnd, 0x202, [IntPtr]0, $l)
Write-Output "clicked gear"
