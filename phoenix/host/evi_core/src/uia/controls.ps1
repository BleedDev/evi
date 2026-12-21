Add-Type -AssemblyName PresentationFramework
$window = [Windows.Markup.XamlReader]::Parse(@'
<Window xmlns="http://schemas.microsoft.com/winfx/2006/xaml/presentation" ShowActivated="False" Width="250" Height="220" Title="Evi control test">
  <StackPanel>
    <GroupBox AutomationProperties.AutomationId="chat-messages-1-2" Header="Test chat" />
    <TextBox AutomationProperties.AutomationId="chat-composer" />
    <Button Name="Actions" AutomationProperties.AutomationId="channel-attach">Channel Actions</Button>
    <Button Name="Leave" AutomationProperties.AutomationId="rtc-disconnect">Disconnect</Button>
    <Button Name="Share" AutomationProperties.AutomationId="rtc-stream">Share Your Screen</Button>
    <CheckBox AutomationProperties.AutomationId="user-panel-mute">Test toggle</CheckBox>
  </StackPanel>
</Window>
'@)
foreach ($name in 'Leave','Share','Actions') {
    $window.FindName($name).Add_Click({param($sender,$eventArgs) $sender.IsEnabled=$false})
}
$timer = [Windows.Threading.DispatcherTimer]::new()
$timer.Interval = [TimeSpan]::FromSeconds(15)
$timer.Add_Tick({$window.Close()})
$timer.Start()
$window.Add_ContentRendered({[Console]::WriteLine([Windows.Interop.WindowInteropHelper]::new($window).Handle.ToInt64())})
$null = $window.ShowDialog()
