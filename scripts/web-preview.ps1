#requires -Version 7.4
# The isolated preview only uses saved desktop connection settings by explicit opt-in.
[CmdletBinding()]
param([switch]$Stop, [switch]$SkipBuild, [switch]$Alongside, [switch]$GatewayOnly, [switch]$DesktopServer)

$ErrorActionPreference = 'Stop'
if (-not $IsWindows) { throw 'Use the manual launch commands in docs/WEB.md on this platform.' }
$root = Split-Path -Parent $PSScriptRoot
$preview = Join-Path $root 'target\web-preview'
$server = Join-Path $preview 'sorotte-server.exe'
# IndexedDB and directory permissions belong to this exact browser origin.
$listen = '127.0.0.1:8090'
$web = Join-Path $preview 'sorotte-web.exe'
$player = Join-Path $preview 'player.wasm'
$legacyWeb = Join-Path $preview 'alongside\sorotte-web.exe'
$desktopMode = Join-Path $preview 'desktop-server.enabled'

# Keep -Alongside -Stop available to retire an older preview independently.
if ($Alongside -and -not $Stop) { throw "Use -GatewayOnly to update http://$listen/." }
$copies = @($server, $web, $legacyWeb)
$existing = @(Get-Process -Name 'sorotte-web', 'sorotte-server' -ErrorAction SilentlyContinue |
    Where-Object { $_.Path -in $copies })
if ($Stop) {
    foreach ($process in $existing) {
        if ($Alongside -and $process.Path -ne $legacyWeb) { continue }
        if ($GatewayOnly -and $process.Path -ne $web) { continue }
        Stop-Process -InputObject $process
        $process.WaitForExit()
    }
    return
}
if ($GatewayOnly) {
    if ($server -notin $existing.Path) { throw 'Start the main preview first.' }
    if (-not $PSBoundParameters.ContainsKey('DesktopServer') -and $web -in $existing.Path) {
        $DesktopServer = Test-Path -LiteralPath $desktopMode
    }
} elseif ($existing.Count) { throw "Preview already running. Use -GatewayOnly to refresh http://$listen/." }

Push-Location $root
try {
    if (-not $SkipBuild) {
        Push-Location crates/sorotte-web
        try {
            npm.cmd ci --ignore-scripts --no-audit --no-fund
            if ($LASTEXITCODE) { throw 'Browser audio dependency install failed.' }
        } finally { Pop-Location }
        cargo build --locked -p sorotte-web --lib --target wasm32-unknown-unknown --release
        if ($LASTEXITCODE) { throw 'Player build failed. Check rustup target add wasm32-unknown-unknown.' }
        cargo build --locked -p sorotte-server -p sorotte-web
        if ($LASTEXITCODE) { throw 'Server build failed.' }
    }
    $metadata = cargo metadata --no-deps --locked --format-version 1 | ConvertFrom-Json
    if ($LASTEXITCODE) { throw 'Could not find Cargo build output.' }
    $build = $metadata.target_directory
    New-Item -ItemType Directory -Path $preview -Force | Out-Null
    if (-not $GatewayOnly) {
        Copy-Item -LiteralPath (Join-Path $build 'debug\sorotte-server.exe') -Destination $server -Force
    }
    # Stage both builds before interrupting any connections. The running
    # gateway has its own in-memory copy of the WebAssembly module.
    $staged = Join-Path $preview 'sorotte-web.next.exe'
    Copy-Item -LiteralPath (Join-Path $build 'debug\sorotte-web.exe') -Destination $staged -Force
    Copy-Item -LiteralPath (Join-Path $build 'wasm32-unknown-unknown\release\sorotte_web_player.wasm') -Destination $player -Force
    foreach ($process in $existing) {
        if ($process.Path -ne $web -or $process.HasExited) { continue }
        Stop-Process -InputObject $process
        $process.WaitForExit()
    }
    Move-Item -LiteralPath $staged -Destination $web -Force
} finally {
    Pop-Location
}

$environment = @{}
foreach ($key in [Environment]::GetEnvironmentVariables().Keys) {
    if ($key -like 'SOROTTE_*') { $environment[$key] = $null }
}
$environment['SOROTTE_WEB_WASM'] = $player
$environment['SOROTTE_WEB_LISTEN'] = $listen
$launch = @{
    WorkingDirectory = $preview
    WindowStyle = 'Hidden'
    PassThru = $true
    Environment = $environment
}
$started = @()
try {
    if (-not $GatewayOnly) {
        $started += Start-Process @launch -FilePath $server -ArgumentList @(
            '--port', '8999', '--ipv4-only', '--interface-ipv4', '127.0.0.1', '--isolate-rooms'
        ) -RedirectStandardError (Join-Path $preview 'server.log')
    }
    if ($DesktopServer) {
        $environment['SOROTTE_WEB_DESKTOP_SERVER'] = '1'
        foreach ($key in 'SOROTTE_CLIENT_CONFIG_PATH', 'SOROTTE_CLIENT_CONFIG_ROOT', 'SOROTTE_CLIENT_INSTALL_ROOT') {
            $environment[$key] = [Environment]::GetEnvironmentVariable($key)
        }
    }
    $started += Start-Process @launch -FilePath $web -RedirectStandardError (Join-Path $preview 'web.log')
    Start-Sleep -Milliseconds 750
    if ($started.Where({ $_.HasExited }).Count) {
        throw "Preview startup failed. Check $listen, port 8999 and logs in $preview."
    }
    Invoke-WebRequest "http://$listen/player.wasm" -NoProxy -TimeoutSec 5 | Out-Null
    if ($DesktopServer) {
        Set-Content -LiteralPath $desktopMode -Value '1'
        Write-Output "Open http://$listen/ and choose the saved desktop server or Local preview."
    } else {
        if (Test-Path -LiteralPath $desktopMode) { Remove-Item -LiteralPath $desktopMode }
        Write-Output "Open http://$listen/ or connect a desktop client to 127.0.0.1:8999."
    }
    Write-Output 'Stop the preview with pwsh -File scripts/web-preview.ps1 -Stop'
} catch {
    foreach ($process in $started) {
        if (-not $process.HasExited) { Stop-Process -InputObject $process }
    }
    throw
}
