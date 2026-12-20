# Presses Phoenix's settings rows through UI Automation (Invoke / Select, as a screen reader does):
# the real cursor and the foreground window are never touched. Phoenix's window only.
#   -Open          press User Settings first, if settings isn't open
#   -Rows a,b,..   press each settings row by its name, waiting -Wait ms between
#   -Close         close settings at the end (its Close button)
param([switch]$Open, [string[]]$Rows = @(), [int]$Wait = 800, [switch]$Close)
Add-Type -AssemblyName UIAutomationClient,UIAutomationTypes
$p = Get-Process Discord | Where-Object { $_.Path -like '*\Discord\phoenix*' -and $_.MainWindowHandle -ne 0 } | Select-Object -First 1
if (-not $p) { 'no Phoenix window'; exit 1 }
$AE = [System.Windows.Automation.AutomationElement]
$TW = [System.Windows.Automation.TreeWalker]::ControlViewWalker
$root = $AE::FromHandle($p.MainWindowHandle)
function Settings {
    $c = New-Object System.Windows.Automation.PropertyCondition($AE::ControlTypeProperty, [System.Windows.Automation.ControlType]::Window)
    $root.FindFirst([System.Windows.Automation.TreeScope]::Children, $c)
}
function Press($el, $what) {
    # Only the element itself: pressing an ancestor once pressed Phoenix's switch to the old client
    # (2026-12-20, User Settings looked up while Phoenix was still starting)
    $e = $el
    $o = $null
    if ($e.TryGetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern, [ref]$o)) { $o.Invoke(); return "$(Get-Date -Format HH:mm:ss.fff) invoked $what" }
    if ($e.TryGetCurrentPattern([System.Windows.Automation.SelectionItemPattern]::Pattern, [ref]$o)) { $o.Select(); return "$(Get-Date -Format HH:mm:ss.fff) selected $what" }
    "$what can't be pressed"
}
function Named($scope, $n) {
    $c = New-Object System.Windows.Automation.PropertyCondition($AE::NameProperty, $n)
    $scope.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $c)
}
if ($Open -and -not (Settings)) {
    $g = Named $root 'User Settings'
    if (-not $g -or $g.Current.ControlType -ne [System.Windows.Automation.ControlType]::Button) { 'no User Settings button'; exit 1 }
    Press $g 'User Settings'
    $t = 0
    while (-not (Settings) -and $t -lt 30) { Start-Sleep -Milliseconds 200; $t++ }
    Start-Sleep -Milliseconds 600
}
foreach ($r in $Rows) {
    $s = Settings
    if (-not $s) { "settings isn't open: stopped"; exit 2 }
    # the sidebar's row: the leftmost element with that name (the page title has it too)
    $c = New-Object System.Windows.Automation.PropertyCondition($AE::NameProperty, $r)
    $all = @($s.FindAll([System.Windows.Automation.TreeScope]::Descendants, $c)) | Sort-Object { $_.Current.BoundingRectangle.X }
    if (-not $all) { "no row $r"; continue }
    $said = $null
    foreach ($e in $all) { $said = Press $e $r; if ($said -notlike '*can*t be pressed') { break } }
    $said
    Start-Sleep -Milliseconds $Wait
}
if ($Close) {
    $s = Settings
    if ($s) { $x = Named $s 'Close'; if ($x) { Press $x 'Close' } else { 'no Close button' } }
}
"settings open: $([bool](Settings))"
