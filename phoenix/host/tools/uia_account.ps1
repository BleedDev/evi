# The user panel's structure, names masked (letters -> a, digits -> 9): which element carries the account name
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes
$proc = Get-Process | Where-Object { $_.Path -like "*\Discord\phoenix-*\Discord.exe" -and $_.MainWindowHandle -ne 0 } | Select-Object -First 1
$root = [System.Windows.Automation.AutomationElement]::FromHandle($proc.MainWindowHandle)
function mask($s) { ($s -creplace '\p{L}', 'a') -replace '\d', '9' }
foreach ($id in 'user-panel-account', 'user-panels') {
  $c = New-Object System.Windows.Automation.PropertyCondition([System.Windows.Automation.AutomationElement]::AutomationIdProperty, $id)
  $e = $root.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $c)
  if (-not $e) { "$id : not found"; continue }
  "$id : name '$(mask $e.Current.Name)' type $($e.Current.ControlType.ProgrammaticName)"
  $all = $e.FindAll([System.Windows.Automation.TreeScope]::Descendants, [System.Windows.Automation.Condition]::TrueCondition)
  foreach ($k in $all) { "   $($k.Current.AutomationId) '$(mask $k.Current.Name)' $($k.Current.ControlType.ProgrammaticName)" }
}
