Add-Type @"
using System; using System.Runtime.InteropServices;
public class U { [DllImport("user32.dll")] public static extern IntPtr PostMessageW(IntPtr h,uint m,IntPtr w,IntPtr l); }
"@
$h = [IntPtr]0x2305b0
$x = 275; $y = 162
$l = [IntPtr](($y -shl 16) -bor $x)
# move, then two down-clicks on the pill (off, then on)
[void][U]::PostMessageW($h, 0x200, [IntPtr]0, $l)   # WM_MOUSEMOVE
Start-Sleep -Milliseconds 300
[void][U]::PostMessageW($h, 0x201, [IntPtr]1, $l)   # WM_LBUTTONDOWN
[void][U]::PostMessageW($h, 0x202, [IntPtr]0, $l)   # WM_LBUTTONUP
Start-Sleep -Milliseconds 400
[void][U]::PostMessageW($h, 0x201, [IntPtr]1, $l)
[void][U]::PostMessageW($h, 0x202, [IntPtr]0, $l)
Write-Output "posted"
