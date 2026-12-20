Add-Type -AssemblyName UIAutomationClient,UIAutomationTypes
$proc = Get-Process Discord | Where-Object { $_.MainWindowHandle -ne 0 } | Sort-Object WorkingSet64 -Descending | Select-Object -First 1
$root = [System.Windows.Automation.AutomationElement]::FromHandle($proc.MainWindowHandle)
$TS = [System.Windows.Automation.TreeScope]::Descendants
$cond = [System.Windows.Automation.Condition]::TrueCondition
$items = $root.FindAll($TS, $cond)
Write-Output "== nav-column region (x 480..780), sorted by y =="
$rows = @()
foreach ($e in $items) {
  $r = $e.Current.BoundingRectangle
  if ($r.Width -le 0 -or $r.X -lt 480 -or $r.X -gt 780) { continue }
  $n = $e.Current.Name
  $ct = $e.Current.ControlType.ProgrammaticName -replace 'ControlType.',''
  $rows += [pscustomobject]@{ y=[int]$r.Y; x=[int]$r.X; w=[int]$r.Width; h=[int]$r.Height; ct=$ct; n=$n }
}
$rows | Sort-Object y | Select-Object -First 12 | ForEach-Object { Write-Output ("{0} '{1}' [{2},{3} {4}x{5}]" -f $_.ct,$_.n,$_.x,$_.y,$_.w,$_.h) }
Write-Output "== content pane candidates (x 780..1600, big) =="
foreach ($e in $items) {
  $r = $e.Current.BoundingRectangle
  if ($r.Width -lt 400 -or $r.X -lt 780) { continue }
  $ct = $e.Current.ControlType.ProgrammaticName -replace 'ControlType.',''
  Write-Output ("{0} '{1}' [{2:n0},{3:n0} {4:n0}x{5:n0}]" -f $ct,$e.Current.Name,$r.X,$r.Y,$r.Width,$r.Height)
}
