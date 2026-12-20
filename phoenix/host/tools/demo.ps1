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
[void][U]::SetProcessDpiAwarenessContext([IntPtr](-4))
function Click($h,$x,$y){ $l=[IntPtr](($y -shl 16) -bor $x); [void][U]::PostMessageW($h,0x200,[IntPtr]0,$l); [void][U]::PostMessageW($h,0x201,[IntPtr]1,$l); [void][U]::PostMessageW($h,0x202,[IntPtr]0,$l) }
$proc = Get-Process Discord | ?{ $_.MainWindowHandle -ne 0 } | sort WorkingSet64 -Desc | select -First 1
$h = $proc.MainWindowHandle
$cr = New-Object RECT; [void][U]::GetClientRect($h,[ref]$cr); $clientW = $cr.r-$cr.l
$org = New-Object PT; [void][U]::ClientToScreen($h,[ref]$org)
$u = Get-Content "C:\Users\Public\evi-phoenix\uia.txt"
$sx=0;$sy=0;$sw=0; foreach($kv in ($u -split ';')){ $p=$kv -split '='; if($p[0]-eq'sx'){$sx=[int]$p[1]}; if($p[0]-eq'sy'){$sy=[int]$p[1]}; if($p[0]-eq'sw'){$sw=[int]$p[1]} }
$csx=$sx-$org.x; $csy=$sy-$org.y; $cx=$csx+$sw; $cw=$clientW-$cx
# launcher
$laX=$cx+$cw-124-28; $laY=$csy+14
Click $h ($laX+62) ($laY+18)
Start-Sleep -Milliseconds 500
# row 0 pill
$ix=$cx+40; $iw=$cw-80; $ry=$csy+150; $pl=$ix+$iw-58; $pt=$ry+14
Click $h ($pl+20) ($pt+12)
Write-Output "done launcher=($laX,$laY) row0pill=($pl,$pt)"
