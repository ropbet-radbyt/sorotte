param(
    [string]$Sdk = $env:WEBVIEW2_SDK,
    [ValidateSet("debug", "release")]
    [string]$Profile = "debug",
    [string]$Destination,
    [switch]$PinnedSdk
)
$ErrorActionPreference = "Stop"
if (-not $Sdk) {
    $Sdk = Join-Path $HOME ".nuget\packages\microsoft.web.webview2\1.0.4402.50"
}
$root = Split-Path $PSScriptRoot
$source = Join-Path $root "crates\sorotte-gui\casting"
$shared = Join-Path $root "crates\sorotte-web\static"
$dest = if ($Destination) { $Destination } else { Join-Path $root "target\$Profile\casting" }
if ($PinnedSdk) {
    # Only the verified NuGet archive may supply a redistributable build.
    $version = "1.0.4402.50"
    $expected = "ce932a5fc2e49a050839434eec3d31f8ff0b7cb8e2ffcc79cb541b256f4b1f2b"
    $cache = Join-Path $root "target\webview2"
    New-Item -ItemType Directory -Force -Path $cache | Out-Null
    $archive = Join-Path $cache "microsoft.web.webview2.$version.zip"
    if (!(Test-Path -LiteralPath $archive)) {
        $uri = "https://api.nuget.org/v3-flatcontainer/microsoft.web.webview2/$version/microsoft.web.webview2.$version.nupkg"
        Invoke-WebRequest -UseBasicParsing -Uri $uri -OutFile $archive
    }
    if ((Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash -ne $expected) {
        throw "Unexpected WebView2 SDK digest. Check or remove the cached archive at $archive."
    }
    $Sdk = Join-Path $cache ([guid]::NewGuid().ToString("N"))
    Expand-Archive -LiteralPath $archive -DestinationPath $Sdk
}
$compiler = Join-Path $env:WINDIR "Microsoft.NET\Framework64\v4.0.30319\csc.exe"
New-Item -ItemType Directory -Force "$dest\ui" | Out-Null
Copy-Item "$Sdk\LICENSE.txt","$Sdk\NOTICE.txt" $dest
Copy-Item "$Sdk\lib\net462\Microsoft.Web.WebView2.Core.dll" $dest
Copy-Item "$Sdk\lib\net462\Microsoft.Web.WebView2.WinForms.dll" $dest
Copy-Item "$Sdk\runtimes\win-x64\native\WebView2Loader.dll" $dest
Copy-Item "$source\index.html","$source\host.css","$source\host.js","$source\audio.js","$shared\cast.css","$shared\cast.js" "$dest\ui"
& $compiler /nologo /t:winexe /platform:x64 "/out:$dest\SorotteCast.exe" `
    "/r:$dest\Microsoft.Web.WebView2.Core.dll" "/r:$dest\Microsoft.Web.WebView2.WinForms.dll" `
    /r:System.Windows.Forms.dll /r:System.Drawing.dll /r:System.Web.Extensions.dll "$source\Host.cs" "$source\WindowAudio.cs" "$source\MpvSurface.cs"
if ($LASTEXITCODE -ne 0) { throw "WebView2 helper build failed" }
