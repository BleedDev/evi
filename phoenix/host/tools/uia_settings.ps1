Add-Type -AssemblyName UIAutomationClient,UIAutomationTypes
$proc = Get-Process Discord | Where-Object { $_.MainWindowHandle -ne 0 } | Sort-Object WorkingSet64 -Descending | Select-Object -First 1
if (-not $proc) { Write-Output "no window"; exit }
$root = [System.Windows.Automation.AutomationElement]::FromHandle($proc.MainWindowHandle)
$AE = [System.Windows.Automation.AutomationElement]
$TS = [System.Windows.Automation.TreeScope]::Descendants
# find the User Settings gear button
$btnCond = New-Object System.Windows.Automation.PropertyCondition($AE::ControlTypeProperty, [System.Windows.Automation.ControlType]::Button)
$all = $root.FindAll($TS, $btnCond)
$gear = $null
foreach ($b in $all) { if ($b.Current.Name -match 'User Settings|^Settings$') { $gear = $b; break } }
if (-not $gear) { Write-Output "gear not found; buttons containing 'setting':"; foreach ($b in $all){ if ($b.Current.Name -match 'etting'){ Write-Output (" - '"+$b.Current.Name+"'") } }; exit }
Write-Output ("invoking '"+$gear.Current.Name+"' at "+$gear.Current.BoundingRectangle)
$inv = $gear.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern)
$inv.Invoke()
Start-Sleep -Milliseconds 900
# dump nav-ish items: ListItem / TabItem / Text in left area
$cond = [System.Windows.Automation.Condition]::TrueCondition
$items = $root.FindAll($TS, $cond)
Write-Output "---- elements after opening settings (name [rect]) ----"
$c=0
foreach ($e in $items) {
  $n = $e.Current.Name; if (-not $n) { continue }
  $r = $e.Current.BoundingRectangle
  if ($r.Width -le 0) { continue }
  $ct = $e.Current.ControlType.ProgrammaticName -replace 'ControlType.',''
  if ($ct -match 'ListItem|TabItem|Button|Text' -and $r.X -lt 520) {
    Write-Output ("{0} '{1}' [{2:n0},{3:n0} {4:n0}x{5:n0}]" -f $ct,$n,$r.X,$r.Y,$r.Width,$r.Height)
    $c++; if ($c -gt 90) { break }
  }
}
