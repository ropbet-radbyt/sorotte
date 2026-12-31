param(
    [string]$OutputDir = "target/gui-release",
    [ValidateSet("stable", "dev")]
    [string]$Channel = "stable",
    [switch]$SkipBuild,
    [string]$QualifiedBundle = "",
    [string]$QualificationReceipt = "",
    [string]$QualificationRunId = $env:GITHUB_RUN_ID
)

$ErrorActionPreference = "Stop"

$ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$RepoRoot = Split-Path -Parent $ScriptDir
Set-Location $RepoRoot

function Resolve-PackagePath {
    param([Parameter(Mandatory = $true)][string]$Path)

    if ([System.IO.Path]::IsPathRooted($Path)) {
        return [System.IO.Path]::GetFullPath($Path)
    }
    return [System.IO.Path]::GetFullPath((Join-Path $RepoRoot $Path))
}

function Assert-PathInsideRepo {
    param([Parameter(Mandatory = $true)][string]$Path)

    $fullPath = [System.IO.Path]::GetFullPath($Path)
    $repoPath = [System.IO.Path]::GetFullPath($RepoRoot)
    $separator = [System.IO.Path]::DirectorySeparatorChar
    $repoPrefix = if ($repoPath.EndsWith([string]$separator)) {
        $repoPath
    } else {
        "$repoPath$separator"
    }
    $comparison = if ($separator -eq '\') {
        [System.StringComparison]::OrdinalIgnoreCase
    } else {
        [System.StringComparison]::Ordinal
    }
    if (
        -not $fullPath.Equals($repoPath, $comparison) -and
        -not $fullPath.StartsWith($repoPrefix, $comparison)
    ) {
        throw "Refusing to mutate path outside repo: $fullPath"
    }
    if ($fullPath.Equals($repoPath, $comparison)) {
        return
    }

    $currentPath = $repoPath
    $relativePath = $fullPath.Substring($repoPrefix.Length)
    foreach ($component in ($relativePath -split '[\\/]')) {
        if ([string]::IsNullOrEmpty($component)) {
            continue
        }
        $currentPath = Join-Path $currentPath $component
        if (-not (Test-Path -LiteralPath $currentPath)) {
            break
        }
        $item = Get-Item -Force -LiteralPath $currentPath
        if (
            ($item.Attributes -band [System.IO.FileAttributes]::ReparsePoint) -ne
            0
        ) {
            throw "Refusing to mutate path through reparse point: $currentPath"
        }
    }
}

function Get-SorotteGuiVersion {
    $metadataJson = & cargo metadata --locked --no-deps --format-version 1
    if ($LASTEXITCODE -ne 0) {
        throw "cargo metadata failed with exit code $LASTEXITCODE"
    }
    $metadata = $metadataJson | ConvertFrom-Json
    $package = $metadata.packages | Where-Object { $_.name -eq "sorotte-gui" } | Select-Object -First 1
    if ($null -eq $package) {
        throw "sorotte-gui package was not found in cargo metadata"
    }
    return [string]$package.version
}

function Get-GitSha {
    # GitHub's PR event SHA can name a merge while this producer checks out the
    # reviewed head. Metadata must identify the checkout that supplied the bytes.
    $sha = & git rev-parse HEAD 2>$null
    if ($LASTEXITCODE -ne 0 -or $sha -notmatch '^[0-9a-f]{40}$') {
        throw "Package source must resolve to a complete Git commit"
    }
    return [string]$sha
}

function Get-GitCommitCreatedAtUtc {
    param([Parameter(Mandatory = $true)][string]$GitSha)

    if ($GitSha -notmatch '^[0-9a-fA-F]{40}$') {
        return $null
    }
    $commitTimestamp = & git show -s --format=%cI $GitSha 2>$null
    if ($LASTEXITCODE -ne 0 -or [string]::IsNullOrWhiteSpace($commitTimestamp)) {
        return $null
    }
    $parsed = [System.DateTimeOffset]::Parse(
        $commitTimestamp.Trim(),
        [System.Globalization.CultureInfo]::InvariantCulture,
        [System.Globalization.DateTimeStyles]::RoundtripKind
    )
    return $parsed.ToUniversalTime().ToString(
        "yyyy-MM-ddTHH:mm:ssZ",
        [System.Globalization.CultureInfo]::InvariantCulture
    )
}

function Write-Utf8ArtifactFile {
    param(
        [Parameter(Mandatory = $true)][string]$Path,
        [Parameter(Mandatory = $true)][string]$Content
    )

    $fullPath = [System.IO.Path]::GetFullPath($Path)
    Assert-PathInsideRepo $fullPath
    $directory = Split-Path -Parent $fullPath
    if (-not (Test-Path -LiteralPath $directory -PathType Container)) {
        throw "Artifact directory does not exist: $directory"
    }
    $leaf = Split-Path -Leaf $fullPath
    $temporaryPath = Join-Path $directory ".$leaf.$PID.$([Guid]::NewGuid().ToString('N')).tmp"
    $backupPath = "$temporaryPath.backup"
    Assert-PathInsideRepo $temporaryPath
    Assert-PathInsideRepo $backupPath
    $stream = $null
    try {
        $encoding = [System.Text.UTF8Encoding]::new($false)
        $text = if (
            $Content.EndsWith("`n", [System.StringComparison]::Ordinal)
        ) {
            $Content
        }
        else {
            "$Content$([System.Environment]::NewLine)"
        }
        $bytes = $encoding.GetBytes($text)
        $stream = [System.IO.File]::Open(
            $temporaryPath,
            [System.IO.FileMode]::CreateNew,
            [System.IO.FileAccess]::Write,
            [System.IO.FileShare]::None
        )
        $stream.Write($bytes, 0, $bytes.Length)
        $stream.Flush($true)
        $stream.Dispose()
        $stream = $null
        if ([System.IO.File]::Exists($fullPath)) {
            [System.IO.File]::Replace($temporaryPath, $fullPath, $backupPath, $true)
            Remove-Item -LiteralPath $backupPath -Force
        }
        else {
            [System.IO.File]::Move($temporaryPath, $fullPath)
        }
    }
    finally {
        if ($null -ne $stream) {
            $stream.Dispose()
        }
        if (Test-Path -LiteralPath $temporaryPath) {
            Remove-Item -LiteralPath $temporaryPath -Force
        }
        if (Test-Path -LiteralPath $backupPath) {
            Remove-Item -LiteralPath $backupPath -Force
        }
    }
}

function Assert-WindowsX64 {
    $runningOnWindows = [System.Runtime.InteropServices.RuntimeInformation]::IsOSPlatform([System.Runtime.InteropServices.OSPlatform]::Windows)
    $arch = [System.Runtime.InteropServices.RuntimeInformation]::ProcessArchitecture.ToString()
    if (-not $runningOnWindows -or $arch -ne "X64") {
        throw "GUI release packaging currently supports Windows x64 only; current platform is $([System.Runtime.InteropServices.RuntimeInformation]::OSDescription) $arch"
    }
}

function Copy-ReleaseFile {
    param(
        [Parameter(Mandatory = $true)][string]$Source,
        [Parameter(Mandatory = $true)][string]$Destination
    )

    if (-not (Test-Path -LiteralPath $Source -PathType Leaf)) {
        throw "Required release file not found: $Source"
    }
    Copy-Item -LiteralPath $Source -Destination $Destination -Force
}

Assert-WindowsX64

if ([bool]$QualifiedBundle -ne [bool]$QualificationReceipt) {
    throw "QualifiedBundle and QualificationReceipt must be supplied together"
}
if ($QualifiedBundle) {
    $QualifiedBundle = Resolve-PackagePath $QualifiedBundle
    & python scripts/release_qualification.py consume --candidate-sha (Get-GitSha) --platform windows-x86_64 --channel $Channel --bundle-dir $QualifiedBundle --complete-receipt $QualificationReceipt --expected-run-id $QualificationRunId
    if ($LASTEXITCODE -ne 0) { throw "GUI qualification receipt does not authorize these exact bundle bytes" }
    $SkipBuild = $true
}

if (-not $SkipBuild) {
    Write-Host "==> Building sorotte-gui release binaries" -ForegroundColor Cyan
    & cargo build --locked --release -p sorotte-gui --bin sorotte-gui
    if ($LASTEXITCODE -ne 0) {
        throw "cargo build sorotte-gui failed with exit code $LASTEXITCODE"
    }
    & cargo build --locked --release -p sorotte-gui --bin sorotte-gui-updater
    if ($LASTEXITCODE -ne 0) {
        throw "cargo build sorotte-gui-updater failed with exit code $LASTEXITCODE"
    }
}

$version = Get-SorotteGuiVersion
$target = "windows-x86_64"
$packageName = "sorotte-gui-$version-$target"
$archiveFileName = "$packageName.zip"
$symbolsPackageName = "$packageName-symbols"
$symbolsArchiveFileName = "$symbolsPackageName.zip"
$outputRoot = Resolve-PackagePath $OutputDir
$stagingRoot = Join-Path $outputRoot "staging"
$artifactsRoot = Join-Path $outputRoot "artifacts"
$packageRoot = Join-Path $stagingRoot $packageName
$symbolsRoot = Join-Path $stagingRoot $symbolsPackageName
$gitSha = Get-GitSha
$createdAtUtc = if ($Channel -eq "dev") {
    $commitCreatedAtUtc = Get-GitCommitCreatedAtUtc $gitSha
    if ($null -ne $commitCreatedAtUtc) {
        $commitCreatedAtUtc
    }
    else {
        (Get-Date).ToUniversalTime().ToString(
            "yyyy-MM-ddTHH:mm:ssZ",
            [System.Globalization.CultureInfo]::InvariantCulture
        )
    }
}
else {
    (Get-Date).ToUniversalTime().ToString(
        "yyyy-MM-ddTHH:mm:ssZ",
        [System.Globalization.CultureInfo]::InvariantCulture
    )
}

Assert-PathInsideRepo $stagingRoot
Assert-PathInsideRepo $artifactsRoot
Assert-PathInsideRepo $packageRoot
Assert-PathInsideRepo $symbolsRoot
if (Test-Path -LiteralPath $packageRoot) {
    Remove-Item -LiteralPath $packageRoot -Recurse -Force
}
if (Test-Path -LiteralPath $symbolsRoot) {
    Remove-Item -LiteralPath $symbolsRoot -Recurse -Force
}
New-Item -ItemType Directory -Force -Path $packageRoot | Out-Null
New-Item -ItemType Directory -Force -Path $artifactsRoot | Out-Null

$releaseDir = if ($QualifiedBundle) { $QualifiedBundle } else { Join-Path $RepoRoot "target/release" }
Copy-ReleaseFile (Join-Path $releaseDir "sorotte-gui.exe") (Join-Path $packageRoot "sorotte-gui.exe")
Copy-ReleaseFile (Join-Path $releaseDir "sorotte-gui-updater.exe") (Join-Path $packageRoot "sorotte-gui-updater.exe")
Copy-ReleaseFile (Join-Path $RepoRoot "README.md") (Join-Path $packageRoot "README.md")
Copy-ReleaseFile (Join-Path $RepoRoot "LICENSE") (Join-Path $packageRoot "LICENSE")
& (Join-Path $ScriptDir "build-cast-panel.ps1") -Profile release -PinnedSdk -Destination (Join-Path $packageRoot "casting")
if ($LASTEXITCODE -ne 0) { throw "Casting helper packaging failed" }
$packageResources = Join-Path $packageRoot "resources"
New-Item -ItemType Directory -Force -Path $packageResources | Out-Null
Copy-ReleaseFile (Join-Path $RepoRoot "resources/sorotte_syncplayintf.lua") (Join-Path $packageResources "sorotte_syncplayintf.lua")

& python (Join-Path $RepoRoot "scripts/dependency_policy.py") inventory --repo-root $RepoRoot --package sorotte-gui --target x86_64-pc-windows-msvc --payload $packageRoot --output (Join-Path $packageRoot "DEPENDENCIES.json")
if ($LASTEXITCODE -ne 0) {
    throw "GUI dependency inventory generation failed with exit code $LASTEXITCODE"
}

$pdbPaths = @()
foreach ($pdbName in @("sorotte_gui.pdb", "sorotte-gui.pdb", "sorotte_gui_updater.pdb", "sorotte-gui-updater.pdb")) {
    $pdbPath = Join-Path $releaseDir $pdbName
    if (Test-Path -LiteralPath $pdbPath -PathType Leaf) {
        $pdbPaths += $pdbPath
    }
}

$installFiles = @(
    Get-ChildItem -LiteralPath $packageRoot -Recurse -File | Sort-Object FullName | ForEach-Object {
        $relativePath = $_.FullName.Substring($packageRoot.Length) -replace '^[\\/]+', ''
        $relativePath = $relativePath.Replace('\\', '/')
        $fileHash = Get-FileHash -LiteralPath $_.FullName -Algorithm SHA256
        [ordered]@{
            path = $relativePath
            sha256 = $fileHash.Hash.ToLowerInvariant()
        }
    }
)

$installMarker = [ordered]@{
    schema = "sorotte-gui-install-manifest-v2"
    app = "sorotte-gui"
    channel = $Channel
    version = $version
    git_sha = $gitSha
    created_at_utc = $createdAtUtc
    target = $target
    files = $installFiles
}
Write-Utf8ArtifactFile `
    -Path (Join-Path $packageRoot "sorotte-install.json") `
    -Content ($installMarker | ConvertTo-Json -Depth 4)

$archivePath = Join-Path $artifactsRoot $archiveFileName
if (Test-Path -LiteralPath $archivePath) {
    Remove-Item -LiteralPath $archivePath -Force
}
$symbolsArchivePath = Join-Path $artifactsRoot $symbolsArchiveFileName
$symbolsChecksumPath = "$symbolsArchivePath.sha256"
if (Test-Path -LiteralPath $symbolsArchivePath) {
    Remove-Item -LiteralPath $symbolsArchivePath -Force
}
if (Test-Path -LiteralPath $symbolsChecksumPath) {
    Remove-Item -LiteralPath $symbolsChecksumPath -Force
}

Write-Host "==> Creating $archivePath" -ForegroundColor Cyan
$packageContents = Get-ChildItem -LiteralPath $packageRoot
Compress-Archive -LiteralPath $packageContents.FullName -DestinationPath $archivePath -Force

$hash = Get-FileHash -LiteralPath $archivePath -Algorithm SHA256
$checksumPath = "$archivePath.sha256"
Write-Utf8ArtifactFile `
    -Path $checksumPath `
    -Content "$($hash.Hash.ToLowerInvariant())  $archiveFileName"

$manifestPath = Join-Path $artifactsRoot "sorotte-update-manifest.json"
$manifest = [ordered]@{
    schema = "sorotte-gui-update-manifest-v1"
    app = "sorotte-gui"
    channel = $Channel
    version = $version
    git_sha = $gitSha
    created_at_utc = $createdAtUtc
    target = $target
    package = $archiveFileName
    sha256 = $hash.Hash.ToLowerInvariant()
}
Write-Utf8ArtifactFile -Path $manifestPath -Content ($manifest | ConvertTo-Json -Depth 4)

if ($pdbPaths.Count -gt 0) {
    New-Item -ItemType Directory -Force -Path $symbolsRoot | Out-Null
    foreach ($pdbPath in $pdbPaths) {
        Copy-Item -LiteralPath $pdbPath -Destination (Join-Path $symbolsRoot (Split-Path -Leaf $pdbPath)) -Force
    }

    Write-Host "==> Creating $symbolsArchivePath" -ForegroundColor Cyan
    $symbolsContents = Get-ChildItem -LiteralPath $symbolsRoot
    Compress-Archive -LiteralPath $symbolsContents.FullName -DestinationPath $symbolsArchivePath -Force

    $symbolsHash = Get-FileHash -LiteralPath $symbolsArchivePath -Algorithm SHA256
    Write-Utf8ArtifactFile `
        -Path $symbolsChecksumPath `
        -Content "$($symbolsHash.Hash.ToLowerInvariant())  $symbolsArchiveFileName"
}

Write-Host ""
Write-Host "GUI release package" -ForegroundColor Cyan
Write-Host $archivePath
Write-Host $checksumPath
Write-Host $manifestPath
if ($pdbPaths.Count -gt 0) {
    Write-Host $symbolsArchivePath
    Write-Host $symbolsChecksumPath
}
