Add-Type @"
using System; using System.Runtime.InteropServices;
public class F {
 [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
 [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr h, int n);
 [DllImport("user32.dll")] public static extern bool BringWindowToTop(IntPtr h);
 [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
 [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint p);
 [DllImport("user32.dll")] public static extern bool AttachThreadInput(uint a, uint b, bool c);
 [DllImport("kernel32.dll")] public static extern uint GetCurrentThreadId();
}
"@
$proc = Get-Process Discord | Where-Object { $_.Path -like "*\Discord\phoenix*" -and $_.MainWindowHandle -ne 0 } | Select-Object -First 1
$h = $proc.MainWindowHandle
$fg = [F]::GetForegroundWindow()
$t1 = [F]::GetWindowThreadProcessId($fg,[ref]([uint32]0))
$cur = [F]::GetCurrentThreadId()
$tt = [F]::GetWindowThreadProcessId($fg, [ref]([uint32]0))
[void][F]::AttachThreadInput($cur, $tt, $true)
[void][F]::ShowWindow($h, 5)   # SW_SHOW (keeps it maximized)
[void][F]::BringWindowToTop($h)
[void][F]::SetForegroundWindow($h)
[void][F]::AttachThreadInput($cur, $tt, $false)
Start-Sleep -Milliseconds 500
Write-Output "fg done"
