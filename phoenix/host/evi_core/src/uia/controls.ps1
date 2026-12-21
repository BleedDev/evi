Add-Type -AssemblyName PresentationFramework
$window = [Windows.Markup.XamlReader]::Parse(@'
<Window xmlns="http://schemas.microsoft.com/winfx/2006/xaml/presentation" ShowActivated="False" Width="250" Height="180" Title="Evi control test">
  <StackPanel>
    <GroupBox AutomationProperties.AutomationId="chat-messages-1-2" Header="Test chat" />
    <TextBox AutomationProperties.AutomationId="chat-composer" />
    <CheckBox AutomationProperties.AutomationId="user-panel-mute">Test toggle</CheckBox>
  </StackPanel>
</Window>
'@)
$timer = [Windows.Threading.DispatcherTimer]::new()
$timer.Interval = [TimeSpan]::FromSeconds(15)
$timer.Add_Tick({$window.Close()})
$timer.Start()
$window.Add_ContentRendered({[Console]::WriteLine([Windows.Interop.WindowInteropHelper]::new($window).Handle.ToInt64())})
$null = $window.ShowDialog()
