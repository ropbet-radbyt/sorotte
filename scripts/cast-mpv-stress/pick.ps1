# Select only this run's uniquely titled, generated test pattern.
param([int]$PanelId, [string]$Title)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName UIAutomationClient,UIAutomationTypes
function Find-TestButton([int]$OwnerId, [string]$Name) {
    for ($i=0; $i -lt 48; $i++) {
        $condition = [System.Windows.Automation.PropertyCondition]::new(
            [System.Windows.Automation.AutomationElement]::ProcessIdProperty, $OwnerId)
        if ($OwnerId -ne $PanelId) {
            $condition = [System.Windows.Automation.OrCondition]::new($condition,
                [System.Windows.Automation.PropertyCondition]::new([System.Windows.Automation.AutomationElement]::ProcessIdProperty, $PanelId))
        }
        $popups = [System.Windows.Automation.AutomationElement]::RootElement.FindAll(
            [System.Windows.Automation.TreeScope]::Children, $condition)
        foreach ($popup in $popups) {
            $elements = $popup.FindAll([System.Windows.Automation.TreeScope]::Descendants,
                [System.Windows.Automation.Condition]::TrueCondition)
            foreach ($el in $elements) {
                if ($el.Current.ControlType -eq [System.Windows.Automation.ControlType]::Button -and
                    $el.Current.Name -clike $Name) { return $el }
            }
        }
        Start-Sleep -Milliseconds 250
    }
    throw "Missing test control $Name"
}
function Invoke-TestButton([int]$OwnerId, [string]$Name) {
    $control = Find-TestButton $OwnerId $Name
    $control.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern).Invoke()
}
if ($Title -eq 'viewer') {
    Invoke-TestButton $PanelId 'Ask to watch'
    exit
}
if ($Title -notmatch '^SorotteStress[0-9]+$') { throw 'Unexpected source title' }
Invoke-TestButton $PanelId 'Choose window'
Start-Sleep -Milliseconds 1300
$browser = @(Get-CimInstance Win32_Process -Filter "Name='msedgewebview2.exe' AND ParentProcessId=$PanelId")
if ($browser.Count -ne 1) { throw 'Expected a dedicated WebView2 browser' }
$browserId = $browser[0].ProcessId
Invoke-TestButton $browserId $Title
$audio = Find-TestButton $browserId 'Also share app audio*'
$toggle = $audio.GetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern)
if ($toggle.Current.ToggleState -eq 'Off') { $toggle.Toggle() }
Start-Sleep -Milliseconds 300
if ($toggle.Current.ToggleState -ne 'On') { throw 'Application audio unavailable' }
Invoke-TestButton $browserId 'Share with Audio'
Invoke-TestButton $PanelId 'Start sharing'
