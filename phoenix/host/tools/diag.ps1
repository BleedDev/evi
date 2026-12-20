Add-Type -AssemblyName UIAutomationClient,UIAutomationTypes
$proc = Get-Process Discord | Where-Object { $_.MainWindowHandle -ne 0 } | Sort-Object WorkingSet64 -Descending | Select-Object -First 1
Write-Output "pid=$($proc.Id) title='$($proc.MainWindowTitle)'"
$root = [System.Windows.Automation.AutomationElement]::FromHandle($proc.MainWindowHandle)
$AE = [System.Windows.Automation.AutomationElement]
$TS = [System.Windows.Automation.TreeScope]::Descendants
$btnCond = New-Object System.Windows.Automation.PropertyCondition($AE::ControlTypeProperty, [System.Windows.Automation.ControlType]::Button)
$btns = $root.FindAll($TS, $btnCond)
Write-Output "buttons total=$($btns.Count)"
foreach ($b in $btns) { if ($b.Current.Name -match 'etting|Evi|User') { Write-Output (" btn '"+$b.Current.Name+"'") } }
$cond = New-Object System.Windows.Automation.PropertyCondition($AE::NameProperty, 'Settings sidebar')
$sb = $root.FindFirst($TS, $cond)
Write-Output ("settings sidebar present: " + ($sb -ne $null))
