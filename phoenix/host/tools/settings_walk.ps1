# Walks Phoenix's settings like a user would, through window messages (the real mouse never moves).
#   -Open           click User Settings first (then waits until settings shows)
#   -Points a:x,y   click each client point (physical px) in turn, waiting -Wait ms; each only while
#                   settings is open (UI Automation sees its Billing row), so nothing lands in chat
#   -Close          Escape at the end
# Only Phoenix's window (path *\Discord\phoenix*), never Electron Discord.
param([switch]$Real, [switch]$Open, [string[]]$Points = @(), [int]$Wait = 700, [switch]$Close)
Add-Type -AssemblyName UIAutomationClient,UIAutomationTypes
Add-Type @"
using System; using System.Runtime.InteropServices;
public class W { [DllImport("user32.dll")] public static extern IntPtr PostMessageW(IntPtr h,uint m,IntPtr w,IntPtr l);
[DllImport("user32.dll")] public static extern bool ScreenToClient(IntPtr h, ref POINT p);
[DllImport("user32.dll")] public static extern bool ClientToScreen(IntPtr h, ref POINT p);
[DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
[DllImport("user32.dll")] public static extern void mouse_event(uint f, int x, int y, uint d, IntPtr e);
[DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
[DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
public struct POINT { public int X; public int Y; } }
"@
$proc = Get-Process Discord | Where-Object { $_.Path -like '*\Discord\phoenix*' -and $_.MainWindowHandle -ne 0 } | Select-Object -First 1
if (-not $proc) { 'no Phoenix window'; exit 1 }
$hwnd = $proc.MainWindowHandle
$AE = [System.Windows.Automation.AutomationElement]
function Named($n) {
    $c = New-Object System.Windows.Automation.PropertyCondition($AE::NameProperty, $n)
    $AE::FromHandle($hwnd).FindFirst([System.Windows.Automation.TreeScope]::Descendants, $c)
}
# Phoenix's settings is a Window element among the main window's children (as Evi's uia.rs reads it)
function SettingsOpen {
    $c = New-Object System.Windows.Automation.PropertyCondition($AE::ControlTypeProperty, [System.Windows.Automation.ControlType]::Window)
    [bool]($AE::FromHandle($hwnd).FindFirst([System.Windows.Automation.TreeScope]::Children, $c))
}
[void][W]::SetProcessDPIAware()
# -Real: the real cursor moves there and clicks (Phoenix hit-tests where the cursor is, not the
# message's point); only while Phoenix is in front
function RealClickAt($x, $y, $what) {
    if ([W]::GetForegroundWindow() -ne $hwnd) { "Phoenix isn't in front: stopped"; exit 3 }
    $p = New-Object W+POINT; $p.X = $x; $p.Y = $y
    [void][W]::ClientToScreen($hwnd, [ref]$p)
    [void][W]::SetCursorPos($p.X, $p.Y)
    Start-Sleep -Milliseconds 60
    [W]::mouse_event(2, 0, 0, 0, [IntPtr]::Zero)
    Start-Sleep -Milliseconds 50
    [W]::mouse_event(4, 0, 0, 0, [IntPtr]::Zero)
    "$(Get-Date -Format HH:mm:ss.fff) really clicked $what at client ($x,$y) = screen ($($p.X),$($p.Y))"
}
function ClickAt($x, $y, $what) {
    if ($Real) { return RealClickAt $x $y $what }
    $l = [IntPtr](($y -shl 16) -bor ($x -band 0xffff))
    [void][W]::PostMessageW($hwnd, 0x200, [IntPtr]0, $l)
    Start-Sleep -Milliseconds 30
    [void][W]::PostMessageW($hwnd, 0x201, [IntPtr]1, $l)
    Start-Sleep -Milliseconds 40
    [void][W]::PostMessageW($hwnd, 0x202, [IntPtr]0, $l)
    "$(Get-Date -Format HH:mm:ss.fff) clicked $what at client ($x,$y)"
}
if ($Open -and -not (SettingsOpen)) {
    $g = Named 'User Settings'
    if (-not $g) { $g = Named ('Kullan' + [char]0x131 + 'c' + [char]0x131 + ' Ayarlar' + [char]0x131) }
    if (-not $g) { 'no settings button'; exit 1 }
    $r = $g.Current.BoundingRectangle
    $p = New-Object W+POINT; $p.X = [int]($r.X + $r.Width / 2); $p.Y = [int]($r.Y + $r.Height / 2)
    [void][W]::ScreenToClient($hwnd, [ref]$p)
    ClickAt $p.X $p.Y 'User Settings'
    $t = 0
    while (-not (SettingsOpen) -and $t -lt 30) { Start-Sleep -Milliseconds 200; $t++ }
    Start-Sleep -Milliseconds 800
}
foreach ($pt in $Points) {
    $t = 0
    while (-not (SettingsOpen) -and $t -lt 10) { Start-Sleep -Milliseconds 150; $t++ }
    if (-not (SettingsOpen)) { "$(Get-Date -Format HH:mm:ss.fff) settings isn't open: stopped"; exit 2 }
    $name, $xy = $pt -split ':'
    $x, $y = $xy -split ','
    ClickAt ([int]$x) ([int]$y) $name
    Start-Sleep -Milliseconds $Wait
}
if ($Close -and (SettingsOpen)) {
    [void][W]::PostMessageW($hwnd, 0x100, [IntPtr]0x1B, [IntPtr]0x00010001)
    [void][W]::PostMessageW($hwnd, 0x101, [IntPtr]0x1B, [IntPtr]0xC0010001)
    "$(Get-Date -Format HH:mm:ss.fff) Escape"
}
"settings open at the end: $(SettingsOpen)"
