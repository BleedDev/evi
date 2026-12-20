param([int]$x,[int]$y)
Add-Type @"
using System; using System.Runtime.InteropServices;
public class U { [DllImport("user32.dll")] public static extern IntPtr PostMessageW(IntPtr h,uint m,IntPtr w,IntPtr l); }
"@
$proc = Get-Process Discord | Where-Object { $_.MainWindowHandle -ne 0 } | Sort-Object WorkingSet64 -Descending | Select-Object -First 1
$h = $proc.MainWindowHandle
$l = [IntPtr](($y -shl 16) -bor $x)
[void][U]::PostMessageW($h, 0x200, [IntPtr]0, $l)
[void][U]::PostMessageW($h, 0x201, [IntPtr]1, $l)
[void][U]::PostMessageW($h, 0x202, [IntPtr]0, $l)
Write-Output "clicked ($x,$y) on $h"
