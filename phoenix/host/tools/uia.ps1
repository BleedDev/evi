param([int]$depth=12, [string]$filter='')
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes
$procs = Get-Process Discord -ErrorAction SilentlyContinue | Where-Object { $_.Path -like '*phoenix-*' -and $_.MainWindowHandle -ne 0 }
foreach ($p in $procs) {
  $root = [System.Windows.Automation.AutomationElement]::FromHandle($p.MainWindowHandle)
  $walker = [System.Windows.Automation.TreeWalker]::RawViewWalker
  function dump($el, $d) {
    if ($d -gt $depth) { return }
    $c = $el.Current
    $r = $c.BoundingRectangle
    $line = ('  ' * $d) + "$($c.ControlType.ProgrammaticName -replace 'ControlType.','') '$($c.Name)' id=$($c.AutomationId) [$r]"
    try { $sel = $el.GetCurrentPattern([System.Windows.Automation.SelectionItemPattern]::Pattern); if ($sel.Current.IsSelected) { $line += ' SELECTED' } } catch {}
    if (-not $filter -or $line -match $filter) { $line }
    $ch = $walker.GetFirstChild($el)
    while ($ch) { dump $ch ($d+1); $ch = $walker.GetNextSibling($ch) }
  }
  "window $($p.Id) $($p.MainWindowTitle)"
  dump $root 0
}
