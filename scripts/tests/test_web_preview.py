import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path


LAUNCHER = Path(__file__).resolve().parents[1] / "web-preview.ps1"


@unittest.skipUnless(os.name == "nt" and shutil.which("pwsh"), "Windows preview launcher")
class WebPreviewTests(unittest.TestCase):
    def test_refresh_keeps_origin_and_stages_before_stopping_gateway(self) -> None:
        # Run the launcher against fake binaries and processes, independent of
        # any real Sorotte rooms or listeners on this machine.
        with tempfile.TemporaryDirectory() as temp:
            scripts = Path(temp) / "scripts"
            scripts.mkdir()
            shutil.copyfile(LAUNCHER, scripts / LAUNCHER.name)
            result = subprocess.run(
                ["pwsh", "-NoProfile", "-Command", REFRESH],
                cwd=temp,
                capture_output=True,
                text=True,
                timeout=30,
            )
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            self.assertIn("Open http://127.0.0.1:8090/", result.stdout)


REFRESH = r"""
$ErrorActionPreference = 'Stop'
$testRoot = (Get-Location).Path
$live = Join-Path $testRoot 'target\web-preview'
$gateway = Join-Path $live 'sorotte-web.exe'
$calls = [System.Collections.Generic.List[string]]::new()
function Get-Process {
    foreach ($name in 'sorotte-server.exe', 'sorotte-web.exe', 'alongside\sorotte-web.exe') {
        $p = [pscustomobject]@{ Path = Join-Path $live $name; HasExited = $false }
        $p | Add-Member ScriptMethod WaitForExit {}
        $p
    }
}
function Stop-Process($InputObject) { $calls.Add("stop $($InputObject.Path)") }
function Start-Process($FilePath, $Environment) {
    $calls.Add("start $FilePath $($Environment.SOROTTE_WEB_LISTEN)")
    if ($Environment.SOROTTE_WEB_DESKTOP_SERVER) { $calls.Add("desktop $($Environment.SOROTTE_WEB_DESKTOP_SERVER)") }
    [pscustomobject]@{ HasExited = $false }
}
function Invoke-WebRequest($Uri) { $calls.Add("check $Uri") }
function cargo {
    $global:LASTEXITCODE = 0
    @{ target_directory = "$testRoot\target" } | ConvertTo-Json
}
New-Item -ItemType Directory -Path $live, 'target\debug', 'target\wasm32-unknown-unknown\release' | Out-Null
Set-Content -LiteralPath $gateway -Value 'old'
Set-Content -LiteralPath 'target\debug\sorotte-web.exe' -Value 'new'
try {
    & .\scripts\web-preview.ps1 -Alongside -SkipBuild
    throw 'Unexpected second preview.'
} catch {
    if ($_.Exception.Message -notlike '*-GatewayOnly*127.0.0.1:8090/*') { throw }
}
try {
    & .\scripts\web-preview.ps1 -GatewayOnly -SkipBuild
    throw 'A missing module should have failed staging.'
} catch [System.Management.Automation.ItemNotFoundException] {}
if ($calls.Count -or (Get-Content $gateway) -ne 'old') { throw 'Failed staging disrupted the preview.' }
Set-Content -LiteralPath 'target\wasm32-unknown-unknown\release\sorotte_web_player.wasm' -Value 'module'
& .\scripts\web-preview.ps1 -GatewayOnly -SkipBuild
$expected = @("stop $gateway", "start $gateway 127.0.0.1:8090", 'check http://127.0.0.1:8090/player.wasm')
if (($calls -join ',') -ne ($expected -join ',') -or (Get-Content $gateway) -ne 'new') { throw "Unexpected refresh $calls" }
$expectedDesktop = @($expected[0], $expected[1], 'desktop 1', $expected[2])
$calls.Clear()
& .\scripts\web-preview.ps1 -GatewayOnly -SkipBuild -DesktopServer
if (($calls -join ',') -ne ($expectedDesktop -join ',')) { throw "Desktop launch failed $calls" }
$calls.Clear()
& .\scripts\web-preview.ps1 -GatewayOnly -SkipBuild
if (($calls -join ',') -ne ($expectedDesktop -join ',')) { throw "Refresh forgot desktop mode $calls" }
$calls.Clear()
& .\scripts\web-preview.ps1 -GatewayOnly -SkipBuild -DesktopServer:$false
if (($calls -join ',') -ne ($expected -join ',')) { throw "Desktop opt-out failed $calls" }
"""


if __name__ == "__main__":
    unittest.main()
