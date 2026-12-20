# Evi UIA poller: EVENT-DRIVEN. UIA fires a focus-changed event the instant the
# Settings screen opens or closes, so we rescan then (not on a timer). While
# Settings is open we also refresh the sidebar rect fast for scroll/resize.
Add-Type -AssemblyName UIAutomationClient,UIAutomationTypes
$AE = [System.Windows.Automation.AutomationElement]
$TS = [System.Windows.Automation.TreeScope]::Descendants
$Auto = [System.Windows.Automation.Automation]
$out = "C:\Users\Public\evi-phoenix\uia.txt"
$condSb = New-Object System.Windows.Automation.PropertyCondition($AE::NameProperty, 'Settings sidebar')
$condLo = New-Object System.Windows.Automation.PropertyCondition($AE::NameProperty, 'Log Out')

$script:root = $null; $script:rootH = [IntPtr]::Zero; $script:open = $false

function Resolve-Root {
  $proc = Get-Process Discord -ErrorAction SilentlyContinue |
    Where-Object { $_.MainWindowHandle -ne 0 } |
    Sort-Object WorkingSet64 -Descending | Select-Object -First 1
  if (-not $proc) { return $false }
  if ($script:root -eq $null -or $script:rootH -ne $proc.MainWindowHandle) {
    $script:rootH = $proc.MainWindowHandle
    $script:root = $AE::FromHandle($script:rootH)
  }
  return $true
}

function Scan {
  try {
    if (-not (Resolve-Root)) { [System.IO.File]::WriteAllText($out, 'open=0'); $script:open = $false; return }
    $sb = $script:root.FindFirst($TS, $condSb)
    if ($sb -ne $null -and $sb.Current.BoundingRectangle.Width -gt 0) {
      $r = $sb.Current.BoundingRectangle
      $line = "open=1;sx=$([int]$r.X);sy=$([int]$r.Y);sw=$([int]$r.Width);sh=$([int]$r.Height)"
      $lo = $script:root.FindFirst($TS, $condLo)
      if ($lo -ne $null -and $lo.Current.BoundingRectangle.Width -gt 0) {
        $lr = $lo.Current.BoundingRectangle
        $line += ";lx=$([int]$lr.X);ly=$([int]$lr.Y);lw=$([int]$lr.Width);lh=$([int]$lr.Height)"
      }
      [System.IO.File]::WriteAllText($out, $line)
      $script:open = $true
    } else {
      [System.IO.File]::WriteAllText($out, 'open=0')
      $script:open = $false
    }
  } catch { try { [System.IO.File]::WriteAllText($out, 'open=0') } catch {}; $script:open = $false }
}

# instant open/close: rescan whenever UI focus moves (settings takes/releases focus)
$focusCb = [System.Windows.Automation.AutomationFocusChangedEventHandler] { param($s, $e) Scan }
$Auto::AddAutomationFocusChangedEventHandler($focusCb)

Write-Output "evi uia poller (event-driven) running"
Scan
while ($true) {
  if ($script:open) { Scan; Start-Sleep -Milliseconds 40 }   # keep rect fresh while open
  else { Start-Sleep -Milliseconds 120 }                      # idle; focus event wakes us
}
