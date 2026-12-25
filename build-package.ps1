[CmdletBinding()]
param(
    [string]$ProjectRoot = $(if ($PSScriptRoot) { $PSScriptRoot } else { (Get-Location).Path })
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

<#
.SYNOPSIS
    Builds release binaries (oxidepad.exe and updateoxidepad.exe), packages them with
    target/release/plugins into release/oxidepad_<YYMMDD><a-z>.zip, and updates README.md
    and oxidepad.exe.sha256 with the latest oxidepad.exe SHA-256 checksum and version.
#>

function Get-CargoVersion {
    param(
        [Parameter(Mandatory)]
        [string]$CargoTomlPath
    )

    if (-not (Test-Path -LiteralPath $CargoTomlPath -PathType Leaf)) {
        throw "Cargo.toml not found at '$CargoTomlPath'."
    }

    $lines = [System.IO.File]::ReadAllText($CargoTomlPath) -split "\r?\n"
    $inPackageSection = $false

    foreach ($line in $lines) {
        $trimmed = $line.Trim()
        if ($trimmed -match '^\[\[?([A-Za-z0-9_.-]+)\]?\]\s*(#.*)?$') {
            $inPackageSection = ($Matches[1] -eq 'package')
            continue
        }

        if ($inPackageSection -and $line -match '^\s*version\s*=\s*"([^"]+)"') {
            return $Matches[1]
        }
    }

    throw "Could not find a 'version' field under [package] in '$CargoTomlPath'."
}

function Sync-CargoVersion {
    param(
        [Parameter(Mandatory)]
        [string]$CargoTomlPath,

        [Parameter(Mandatory)]
        [string]$ExpectedVersion
    )

    if (-not (Test-Path -LiteralPath $CargoTomlPath -PathType Leaf)) {
        throw "Cargo.toml not found at '$CargoTomlPath'."
    }

    $rawContent = [System.IO.File]::ReadAllText($CargoTomlPath)
    $newline = if ($rawContent.Contains("`r`n")) { "`r`n" } else { "`n" }
    $lines = $rawContent -split "\r?\n"

    $inPackageSection = $false
    $foundVersion = $false
    $currentVersion = $null

    for ($i = 0; $i -lt $lines.Count; $i++) {
        $line = $lines[$i]
        $trimmed = $line.Trim()

        # Track TOML section headers (including [[bin]]) so we only update `version` inside [package].
        if ($trimmed -match '^\[\[?([A-Za-z0-9_.-]+)\]?\]\s*(#.*)?$') {
            $inPackageSection = ($Matches[1] -eq 'package')
            continue
        }

        if ($inPackageSection -and $line -match '^(\s*version\s*=\s*")([^"]*)(".*)$') {
            $foundVersion = $true
            $currentVersion = $Matches[2]
            if ($currentVersion -ne $ExpectedVersion) {
                $lines[$i] = "$($Matches[1])$ExpectedVersion$($Matches[3])"
            }
            break
        }
    }

    if (-not $foundVersion) {
        throw "Could not find a 'version' field under [package] in '$CargoTomlPath'."
    }

    if ($currentVersion -eq $ExpectedVersion) {
        Write-Host "Cargo.toml version is already up to date ($ExpectedVersion)." -ForegroundColor Cyan
    }
    else {
        $updatedContent = $lines -join $newline
        # Write UTF-8 without BOM so Cargo and Git handle the file cleanly across Windows PowerShell 5.1 and 7+.
        $utf8NoBom = [System.Text.UTF8Encoding]::new($false)
        [System.IO.File]::WriteAllText($CargoTomlPath, $updatedContent, $utf8NoBom)
        Write-Host "Updated Cargo.toml version: $currentVersion -> $ExpectedVersion" -ForegroundColor Yellow
    }

    return $ExpectedVersion
}

function Invoke-ReleaseBuild {
    param(
        [Parameter(Mandatory)]
        [string]$WorkingDirectory
    )

    if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
        throw "Cargo was not found on PATH. Install Rust/Cargo before running build-package.ps1."
    }

    Write-Host "Building OxidePad in release mode..." -ForegroundColor Cyan

    Push-Location -LiteralPath $WorkingDirectory
    $previousErrorAction = $ErrorActionPreference
    try {
        # Cargo writes normal build progress to stderr; allow stderr output and check $LASTEXITCODE directly.
        $ErrorActionPreference = "Continue"
        & cargo build --release --locked
        return $LASTEXITCODE
    }
    finally {
        $ErrorActionPreference = $previousErrorAction
        Pop-Location
    }
}

function Resolve-OutputZipPath {
    param(
        [Parameter(Mandatory)]
        [string]$OutputDir,

        [Parameter(Mandatory)]
        [string]$DateStamp
    )

    # Always append a suffix from 'a' to 'z' (e.g. oxidepad_261215a.zip, oxidepad_261215b.zip)
    # so multiple builds on the same day never collide or overwrite earlier packages.
    foreach ($charCode in [int][char]'a'..[int][char]'z') {
        $suffix = [char]$charCode
        $candidate = Join-Path -Path $OutputDir -ChildPath "oxidepad_${DateStamp}${suffix}.zip"
        if (-not (Test-Path -LiteralPath $candidate)) {
            return $candidate
        }
    }

    throw "Filename conflict: all suffixes (a-z) are already used for 'oxidepad_${DateStamp}[a-z].zip' in '$OutputDir'."
}

function New-ReleaseArchive {
    param(
        [Parameter(Mandatory)]
        [string]$ReleaseBuildDir,

        [Parameter(Mandatory)]
        [string]$PluginsDir,

        [Parameter(Mandatory)]
        [string]$OutputDir,

        [Parameter(Mandatory)]
        [string]$DateStamp
    )

    $exePath = Join-Path -Path $ReleaseBuildDir -ChildPath "oxidepad.exe"
    $updaterExePath = Join-Path -Path $ReleaseBuildDir -ChildPath "updateoxidepad.exe"

    if (-not (Test-Path -LiteralPath $exePath -PathType Leaf)) {
        throw "Expected release executable not found at '$exePath'."
    }
    if (-not (Test-Path -LiteralPath $updaterExePath -PathType Leaf)) {
        throw "Expected updater executable not found at '$updaterExePath'."
    }
    if (-not (Test-Path -LiteralPath $PluginsDir -PathType Container)) {
        throw "Expected plugins directory not found at '$PluginsDir'."
    }

    if (-not (Test-Path -LiteralPath $OutputDir -PathType Container)) {
        New-Item -ItemType Directory -Path $OutputDir -Force | Out-Null
    }

    Add-Type -AssemblyName System.IO.Compression
    Add-Type -AssemblyName System.IO.Compression.FileSystem

    $zipPath = Resolve-OutputZipPath -OutputDir $OutputDir -DateStamp $DateStamp
    $resolvedPlugins = (Resolve-Path -LiteralPath $PluginsDir).Path.TrimEnd('\', '/')
    $archive = $null
    try {
        $archive = [System.IO.Compression.ZipFile]::Open(
            $zipPath,
            [System.IO.Compression.ZipArchiveMode]::Create
        )
        $level = [System.IO.Compression.CompressionLevel]::Optimal
        [System.IO.Compression.ZipFileExtensions]::CreateEntryFromFile($archive, $exePath, "oxidepad.exe", $level) | Out-Null
        [System.IO.Compression.ZipFileExtensions]::CreateEntryFromFile($archive, $updaterExePath, "updateoxidepad.exe", $level) | Out-Null

        $pluginFiles = Get-ChildItem -LiteralPath $resolvedPlugins -Recurse -File | Sort-Object -Property FullName
        foreach ($file in $pluginFiles) {
            # Skip actual filesystem symlinks/junctions while allowing Cloud Files / SynologyDrive
            # sync placeholders (which set FileAttributes::ReparsePoint with an empty LinkType).
            if ($file.LinkType -in @('SymbolicLink', 'Junction')) {
                continue
            }
            $relative = $file.FullName.Substring($resolvedPlugins.Length).TrimStart('\', '/').Replace('\', '/')
            $entryName = "plugins/$relative"
            [System.IO.Compression.ZipFileExtensions]::CreateEntryFromFile($archive, $file.FullName, $entryName, $level) | Out-Null
        }
    }
    catch {
        if ($null -ne $archive) {
            $archive.Dispose()
            $archive = $null
        }
        if (Test-Path -LiteralPath $zipPath -PathType Leaf) {
            Remove-Item -LiteralPath $zipPath -Force -ErrorAction SilentlyContinue
        }
        throw
    }
    finally {
        if ($null -ne $archive) {
            $archive.Dispose()
        }
    }

    return $zipPath
}

function Write-ChecksumFile {
    param(
        [Parameter(Mandatory)]
        [string]$ChecksumFilePath,

        [Parameter(Mandatory)]
        [string]$Version,

        [Parameter(Mandatory)]
        [string]$ExeSha256,

        [Parameter(Mandatory)]
        [string]$UpdaterSha256
    )

    $content = @(
        "# OxidePad SHA-256 Checksum"
        "# Version: $Version"
        "$ExeSha256  oxidepad.exe"
        "$UpdaterSha256  updateoxidepad.exe"
        ""
    ) -join "`n"

    $utf8NoBom = [System.Text.UTF8Encoding]::new($false)
    [System.IO.File]::WriteAllText($ChecksumFilePath, $content, $utf8NoBom)
}

function Update-ReadmeChecksum {
    param(
        [Parameter(Mandatory)]
        [string]$ReadmePath,

        [Parameter(Mandatory)]
        [string]$ExePath,

        [Parameter(Mandatory)]
        [string]$Version
    )

    if (-not (Test-Path -LiteralPath $ExePath -PathType Leaf)) {
        throw "Expected release executable not found at '$ExePath'."
    }
    if (-not (Test-Path -LiteralPath $ReadmePath -PathType Leaf)) {
        throw "README.md not found at '$ReadmePath'."
    }

    $sha256 = (Get-FileHash -LiteralPath $ExePath -Algorithm SHA256).Hash.ToUpperInvariant()

    $startMarker = "<!-- LATEST_SHA256_START -->"
    $endMarker = "<!-- LATEST_SHA256_END -->"

    $rawContent = [System.IO.File]::ReadAllText($ReadmePath)
    $newline = if ($rawContent.Contains("`r`n")) { "`r`n" } else { "`n" }

    $startIndex = $rawContent.IndexOf($startMarker, [System.StringComparison]::Ordinal)
    $endIndex = $rawContent.IndexOf($endMarker, [System.StringComparison]::Ordinal)
    if ($startIndex -lt 0 -or $endIndex -lt 0 -or $endIndex -le $startIndex) {
        throw "Could not find '$startMarker' / '$endMarker' markers in '$ReadmePath'."
    }

    $replacementLines = @(
        $startMarker
        "- **Version:** ``$Version``"
        "- **File:** ``oxidepad.exe``"
        "- **SHA-256:** ``$sha256``"
        $endMarker
    )
    $replacementBlock = $replacementLines -join $newline

    $before = $rawContent.Substring(0, $startIndex)
    $after = $rawContent.Substring($endIndex + $endMarker.Length)
    $updatedContent = $before + $replacementBlock + $after

    # Write UTF-8 without BOM so Git and Markdown renderers handle the file cleanly.
    $utf8NoBom = [System.Text.UTF8Encoding]::new($false)
    [System.IO.File]::WriteAllText($ReadmePath, $updatedContent, $utf8NoBom)

    return $sha256
}

try {
    $resolvedRoot = (Resolve-Path -LiteralPath $ProjectRoot).Path
    $cargoTomlPath = Join-Path -Path $resolvedRoot -ChildPath "Cargo.toml"
    $readmePath = Join-Path -Path $resolvedRoot -ChildPath "README.md"
    $checksumFilePath = Join-Path -Path $resolvedRoot -ChildPath "oxidepad.exe.sha256"
    $releaseBuildDir = Join-Path -Path $resolvedRoot -ChildPath "target\release"
    $outputDir = Join-Path -Path $resolvedRoot -ChildPath "release"
    $now = Get-Date

    # Step 1: Match Cargo.toml version to today's date (YY.MM.DD; omitting leading zeros on
    # single-digit months/days because Cargo enforces SemVer numeric identifier rules).
    # $expectedVersion = $now.ToString("yy.M.d")
    # $null = Sync-CargoVersion -CargoTomlPath $cargoTomlPath -ExpectedVersion $expectedVersion
    $appVersion = Get-CargoVersion -CargoTomlPath $cargoTomlPath

    # Steps 2 & 3: Build release binaries (oxidepad.exe + updateoxidepad.exe) and stop on errors.
    $buildExitCode = Invoke-ReleaseBuild -WorkingDirectory $resolvedRoot
    if ($buildExitCode -ne 0) {
        Write-Host ""
        Write-Host "BUILD FAILED: Compilation failed with exit code $buildExitCode. Packaging was aborted." -ForegroundColor Red
        try { [console]::Beep(800, 300) } catch {}
        exit $buildExitCode
    }

    # Step 4: Zip oxidepad.exe, updateoxidepad.exe, and repo plugins/ using `/` ZIP entry separators.
    $pluginsDir = Join-Path -Path $resolvedRoot -ChildPath "plugins"
    $zipDateStamp = $now.ToString("yyMMdd")
    $zipPath = New-ReleaseArchive -ReleaseBuildDir $releaseBuildDir -PluginsDir $pluginsDir -OutputDir $outputDir -DateStamp $zipDateStamp

    # Step 5: Capture SHA-256 hashes of oxidepad.exe and updateoxidepad.exe and update README.md + oxidepad.exe.sha256.
    # Clean up the newly created ZIP if checksum synchronization fails so no orphaned release artifact remains.
    $exePath = Join-Path -Path $releaseBuildDir -ChildPath "oxidepad.exe"
    $updaterExePath = Join-Path -Path $releaseBuildDir -ChildPath "updateoxidepad.exe"
    try {
        $exeSha256 = Update-ReadmeChecksum -ReadmePath $readmePath -ExePath $exePath -Version $appVersion
        $updaterSha256 = (Get-FileHash -LiteralPath $updaterExePath -Algorithm SHA256).Hash.ToUpperInvariant()
        Write-ChecksumFile -ChecksumFilePath $checksumFilePath -Version $appVersion -ExeSha256 $exeSha256 -UpdaterSha256 $updaterSha256
    }
    catch {
        if (Test-Path -LiteralPath $zipPath -PathType Leaf) {
            Remove-Item -LiteralPath $zipPath -Force -ErrorAction SilentlyContinue
        }
        throw
    }

    Write-Host ""
    Write-Host "Successfully packaged release archive: $zipPath" -ForegroundColor Green
    Write-Host "oxidepad.exe (v$appVersion) SHA-256: $exeSha256" -ForegroundColor Cyan
    Write-Host "updateoxidepad.exe (v$appVersion) SHA-256: $updaterSha256" -ForegroundColor Cyan
    Write-Host "Updated latest SHA-256 checksum in: $readmePath" -ForegroundColor Green
    Write-Host "Updated checksum manifest: $checksumFilePath" -ForegroundColor Green
}
catch {
    Write-Host ""
    Write-Host "PACKAGING FAILED: $($_.Exception.Message)" -ForegroundColor Red
    try { [console]::Beep(800, 300) } catch {}
    exit 1
}
