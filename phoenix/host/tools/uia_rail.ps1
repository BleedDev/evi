# Selects rail item $args[0] ("rail-home" or the Nth "rail-guild" by index) in Phoenix's main window
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes
$proc = Get-Process | Where-Object { $_.Path -like "*\Discord\phoenix-*\Discord.exe" -and $_.MainWindowHandle -ne 0 } | Select-Object -First 1
$root = [System.Windows.Automation.AutomationElement]::FromHandle($proc.MainWindowHandle)
$want = $args[0]; $n = [int]$args[1]
$c = New-Object System.Windows.Automation.PropertyCondition([System.Windows.Automation.AutomationElement]::AutomationIdProperty, $want)
$all = $root.FindAll([System.Windows.Automation.TreeScope]::Descendants, $c)
"found $($all.Count) $want"
$e = $all[$n]
foreach ($p in $e.GetSupportedPatterns()) { "  pattern $($p.ProgrammaticName)" }
try { $e.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern).Invoke(); "invoked" }
catch { try { $e.GetCurrentPattern([System.Windows.Automation.SelectionItemPattern]::Pattern).Select(); "selected" } catch { "can't: $_" } }
