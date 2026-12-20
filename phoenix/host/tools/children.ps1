Add-Type @'
using System; using System.Collections.Generic; using System.Runtime.InteropServices; using System.Text;
public static class W {
  public delegate bool P(IntPtr h, IntPtr l);
  [DllImport("user32.dll")] static extern bool EnumChildWindows(IntPtr h, P f, IntPtr l);
  [DllImport("user32.dll")] static extern int GetClassName(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
  public struct RECT { public int L,T,R,B; }
  public static List<string> List(IntPtr parent) {
    var o = new List<string>();
    EnumChildWindows(parent, (h, l) => { var sb = new StringBuilder(256); GetClassName(h, sb, 256); RECT r; GetWindowRect(h, out r);
      o.Add(String.Format("{0} {1} vis={2} [{3},{4} {5}x{6}]", h, sb, IsWindowVisible(h), r.L, r.T, r.R - r.L, r.B - r.T)); return true; }, IntPtr.Zero);
    return o; }
}
'@
[W]::SetProcessDPIAware() | Out-Null
$p = Get-Process Discord | Where-Object { $_.Path -like '*phoenix-*' -and $_.MainWindowHandle -ne 0 } | Select-Object -First 1
[W]::List($p.MainWindowHandle)
