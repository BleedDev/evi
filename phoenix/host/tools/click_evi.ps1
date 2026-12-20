Add-Type @"
using System; using System.Runtime.InteropServices;
public struct PT { public int x,y; }
public class U {
 [DllImport("user32.dll")] public static extern bool ClientToScreen(IntPtr h, ref PT p);
 [DllImport("user32.dll")] public static extern IntPtr PostMessageW(IntPtr h,uint m,IntPtr w,IntPtr l);
 [DllImport("user32.dll")] public static extern IntPtr SetProcessDpiAwarenessContext(IntPtr c);
}
"@
[void][U]::SetProcessDpiAwarenessContext([IntPtr](-4))
$proc = Get-Process Discord | ?{ $_.MainWindowHandle -ne 0 } | sort WorkingSet64 -Desc | select -First 1
$h = $proc.MainWindowHandle
$org = New-Object PT; [void][U]::ClientToScreen($h,[ref]$org)
$u = Get-Content "C:\Users\Public\evi-phoenix\uia.txt"
$lx=0;$ly=0;$lw=0;$lh=0
foreach($kv in ($u -split ';')){ $p=$kv -split '='; switch($p[0]){ 'lx'{$lx=[int]$p[1]} 'ly'{$ly=[int]$p[1]} 'lw'{$lw=[int]$p[1]} 'lh'{$lh=[int]$p[1]} } }
if ($lw -eq 0) { Write-Output "no logout rect in uia.txt: $u"; exit }
$cx = $lx - $org.x + [int]($lw/2)
$cy = $ly - $org.y + $lh + 6 + 20
Write-Output "evi nav click client=($cx,$cy) logout=($lx,$ly,$lw,$lh)"
$l = [IntPtr](($cy -shl 16) -bor $cx)
[void][U]::PostMessageW($h,0x200,[IntPtr]0,$l)
[void][U]::PostMessageW($h,0x201,[IntPtr]1,$l)
[void][U]::PostMessageW($h,0x202,[IntPtr]0,$l)
Write-Output "clicked"
