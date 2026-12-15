#requires -Version 7.4
# Keep the local experiment independent of the user's running server and client settings.
[CmdletBinding()]
param([switch]$Stop, [switch]$SkipBuild, [switch]$Alongside, [switch]$GatewayOnly)

$ErrorActionPreference = 'Stop'
if (-not $IsWindows) { throw 'Use the manual launch commands in docs/WEB.md on this platform.' }
$root = Split-Path -Parent $PSScriptRoot
$preview = Join-Path $root 'target\web-preview'
$server = Join-Path $preview 'sorotte-server.exe'
$second = Join-Path $preview 'alongside'
$assets = if ($Alongside) { $second } else { $preview }
$port = if ($Alongside) { 8091 } else { 8090 }
$reuseServer = $GatewayOnly -or $Alongside
$web = Join-Path $assets 'sorotte-web.exe'
$player = Join-Path $assets 'player.wasm'

# Stop only the copies of the binaries belonging to this preview.
$copies = @($server, (Join-Path $preview 'sorotte-web.exe'), (Join-Path $second 'sorotte-web.exe'))
$existing = @(Get-Process -Name 'sorotte-web', 'sorotte-server' -ErrorAction SilentlyContinue |
    Where-Object { $_.Path -in $copies })
if ($Stop) {
    foreach ($process in $existing) {
        if ($reuseServer -and $process.Path -ne $web) { continue }
        Stop-Process -InputObject $process
        $process.WaitForExit()
    }
    return
}
if ($reuseServer) {
    if ($server -notin $existing.Path) { throw 'Start the main preview first.' }
    if ($web -in $existing.Path) { throw "The gateway on port $port is already running. Stop it first." }
} elseif ($existing.Count) { throw 'Preview already running. Use -Stop before restarting.' }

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
    New-Item -ItemType Directory -Path $assets -Force | Out-Null
    if (-not $reuseServer) {
        Copy-Item -LiteralPath (Join-Path $build 'debug\sorotte-server.exe') -Destination $server -Force
    }
    Copy-Item -LiteralPath (Join-Path $build 'debug\sorotte-web.exe') -Destination $web -Force
    Copy-Item -LiteralPath (Join-Path $build 'wasm32-unknown-unknown\release\sorotte_web_player.wasm') -Destination $player -Force
} finally {
    Pop-Location
}

$environment = @{}
foreach ($key in [Environment]::GetEnvironmentVariables().Keys) {
    if ($key -like 'SOROTTE_*') { $environment[$key] = $null }
}
$environment['SOROTTE_WEB_WASM'] = $player
$environment['SOROTTE_WEB_LISTEN'] = "127.0.0.1:$port"
$launch = @{
    WorkingDirectory = $preview
    WindowStyle = 'Hidden'
    PassThru = $true
    Environment = $environment
}
$started = @()
try {
    if (-not $reuseServer) {
        $started += Start-Process @launch -FilePath $server -ArgumentList @(
            '--port', '8999', '--ipv4-only', '--interface-ipv4', '127.0.0.1', '--isolate-rooms'
        ) -RedirectStandardError (Join-Path $preview 'server.log')
    }
    $started += Start-Process @launch -FilePath $web -RedirectStandardError (Join-Path $assets 'web.log')
    Start-Sleep -Milliseconds 750
    if ($started.Where({ $_.HasExited }).Count) {
        throw "Preview startup failed. Check ports 8999 and $port and logs in $assets."
    }
    Invoke-WebRequest "http://127.0.0.1:$port/player.wasm" -NoProxy -TimeoutSec 5 | Out-Null
    Write-Output "Open http://127.0.0.1:$port/ or connect a desktop client to 127.0.0.1:8999."
    Write-Output 'Stop the preview with pwsh -File scripts/web-preview.ps1 -Stop'
} catch {
    foreach ($process in $started) {
        if (-not $process.HasExited) { Stop-Process -InputObject $process }
    }
    throw
}
