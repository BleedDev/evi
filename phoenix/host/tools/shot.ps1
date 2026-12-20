param([int]$pid0, [string]$out = "C:\Users\Public\evi-phoenix\phoenix.png")
Add-Type @"
using System;
using System.Runtime.InteropServices;
public class W {
  [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr h, IntPtr hdc, uint f);
  [DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern IntPtr SetProcessDpiAwarenessContext(IntPtr v);
  public struct RECT { public int l,t,r,b; }
}
"@
[void][W]::SetProcessDpiAwarenessContext([IntPtr](-4))
Add-Type -AssemblyName System.Drawing
$h = (Get-Process -Id $pid0).MainWindowHandle
if ($h -eq 0) { Write-Output "no window handle"; exit }
$r = New-Object W+RECT
[void][W]::GetClientRect($h, [ref]$r)
$w = $r.r - $r.l; $ht = $r.b - $r.t
$bmp = New-Object System.Drawing.Bitmap($w, $ht)
$g = [System.Drawing.Graphics]::FromImage($bmp)
$hdc = $g.GetHdc()
[void][W]::PrintWindow($h, $hdc, 2)
$g.ReleaseHdc($hdc)
$bmp.Save($out)
Write-Output "saved $w x $ht"
