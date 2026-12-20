# Which settings sidebar row Phoenix has selected (UI Automation's SelectionItem), Phoenix's window only
Add-Type -AssemblyName UIAutomationClient,UIAutomationTypes
$p = Get-Process Discord | Where-Object { $_.Path -like '*\Discord\phoenix*' -and $_.MainWindowHandle -ne 0 } | Select-Object -First 1
$AE = [System.Windows.Automation.AutomationElement]
$root = $AE::FromHandle($p.MainWindowHandle)
$c = New-Object System.Windows.Automation.PropertyCondition($AE::IsSelectionItemPatternAvailableProperty, $true)
$out = @()
foreach ($e in $root.FindAll([System.Windows.Automation.TreeScope]::Descendants, $c)) {
    $sp = $e.GetCurrentPattern([System.Windows.Automation.SelectionItemPattern]::Pattern)
    if ($sp.Current.IsSelected) { $out += "'$($e.Current.Name)' $($e.Current.BoundingRectangle)" }
}
if ($out) { $out -join '; ' } else { 'nothing selected' }
