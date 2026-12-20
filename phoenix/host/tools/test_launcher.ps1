Add-Type @"
using System; using System.Runtime.InteropServices;
public struct RECT { public int l,t,r,b; }
public struct PT { public int x,y; }
public class U {
 [DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr h, out RECT r);
 [DllImport("user32.dll")] public static extern bool ClientToScreen(IntPtr h, ref PT p);
 [DllImport("user32.dll")] public static extern IntPtr PostMessageW(IntPtr h,uint m,IntPtr w,IntPtr l);
 [DllImport("user32.dll")] public static extern IntPtr SetProcessDpiAwarenessContext(IntPtr c);
}
"@
# become per-monitor-v2 aware so ClientToScreen/GetClientRect match UIA (physical px)
[void][U]::SetProcessDpiAwarenessContext([IntPtr](-4))
$proc = Get-Process Discord | Where-Object { $_.MainWindowHandle -ne 0 } | Sort-Object WorkingSet64 -Descending | Select-Object -First 1
$h = $proc.MainWindowHandle
$cr = New-Object RECT; [void][U]::GetClientRect($h,[ref]$cr)
$org = New-Object PT; [void][U]::ClientToScreen($h,[ref]$org)
$clientW = $cr.r - $cr.l
# read uia.txt screen sidebar
$u = Get-Content "C:\Users\Public\evi-phoenix\uia.txt"
$sx=0;$sw=0;$sy=0
foreach($kv in ($u -split ';')){ $p=$kv -split '='; if($p[0]-eq'sx'){$sx=[int]$p[1]}; if($p[0]-eq'sy'){$sy=[int]$p[1]}; if($p[0]-eq'sw'){$sw=[int]$p[1]} }
$csx = $sx - $org.x
$csy = $sy - $org.y
$cx = $csx + $sw
$cw = $clientW - $cx
$laX = $cx + $cw - 124 - 28
$laY = $csy + 14
$clickX = $laX + 62; $clickY = $laY + 18
Write-Output "clientW=$clientW org=($($org.x),$($org.y)) csx=$csx cx=$cx cw=$cw launcher=($laX,$laY) click=($clickX,$clickY)"
$l = [IntPtr](($clickY -shl 16) -bor $clickX)
[void][U]::PostMessageW($h,0x200,[IntPtr]0,$l)
[void][U]::PostMessageW($h,0x201,[IntPtr]1,$l)
[void][U]::PostMessageW($h,0x202,[IntPtr]0,$l)
Write-Output "clicked"
