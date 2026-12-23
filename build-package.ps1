[CmdletBinding()]
param(
    [string]$ProjectRoot = $(if ($PSScriptRoot) { $PSScriptRoot } else { (Get-Location).Path })
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

<#
.SYNOPSIS
    Updates Cargo.toml version to today's date, builds a release binary, and packages
    oxidepad.exe plus target/release/plugins into release/oxidepad_<YYMMDD><a-z>.zip.
#>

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

        # Track TOML section headers so we only update `version` inside [package].
        if ($trimmed -match '^\[([A-Za-z0-9_.-]+)\]\s*(#.*)?$') {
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
        throw "Cargo was not found on PATH. Install Rust/Cargo before running package.ps1."
    }

    Write-Host "Building OxidePad in release mode..." -ForegroundColor Cyan

    Push-Location -LiteralPath $WorkingDirectory
    $previousErrorAction = $ErrorActionPreference
    try {
        # Cargo writes normal build progress to stderr; allow stderr output and check $LASTEXITCODE directly.
        $ErrorActionPreference = "Continue"
        & cargo build --release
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
        [string]$OutputDir,

        [Parameter(Mandatory)]
        [string]$DateStamp
    )

    $exePath = Join-Path -Path $ReleaseBuildDir -ChildPath "oxidepad.exe"
    $pluginsPath = Join-Path -Path $ReleaseBuildDir -ChildPath "plugins"

    if (-not (Test-Path -LiteralPath $exePath -PathType Leaf)) {
        throw "Expected release executable not found at '$exePath'."
    }
    if (-not (Test-Path -LiteralPath $pluginsPath -PathType Container)) {
        throw "Expected plugins directory not found at '$pluginsPath'."
    }

    if (-not (Test-Path -LiteralPath $OutputDir -PathType Container)) {
        New-Item -ItemType Directory -Path $OutputDir -Force | Out-Null
    }

    $zipPath = Resolve-OutputZipPath -OutputDir $OutputDir -DateStamp $DateStamp
    Compress-Archive -LiteralPath @($exePath, $pluginsPath) -DestinationPath $zipPath -CompressionLevel Optimal
    return $zipPath
}

try {
    $resolvedRoot = (Resolve-Path -LiteralPath $ProjectRoot).Path
    $cargoTomlPath = Join-Path -Path $resolvedRoot -ChildPath "Cargo.toml"
    $releaseBuildDir = Join-Path -Path $resolvedRoot -ChildPath "target\release"
    $outputDir = Join-Path -Path $resolvedRoot -ChildPath "release"
    $now = Get-Date

    # Step 1: Match Cargo.toml version to today's date (YY.MM.DD; omitting leading zeros on
    # single-digit months/days because Cargo enforces SemVer numeric identifier rules).
    # $expectedVersion = $now.ToString("yy.M.d")
    # $null = Sync-CargoVersion -CargoTomlPath $cargoTomlPath -ExpectedVersion $expectedVersion

    # Steps 2 & 3: Build release binary and stop immediately with notification on errors.
    $buildExitCode = Invoke-ReleaseBuild -WorkingDirectory $resolvedRoot
    if ($buildExitCode -ne 0) {
        Write-Host ""
        Write-Host "BUILD FAILED: Compilation failed with exit code $buildExitCode. Packaging was aborted." -ForegroundColor Red
        try { [console]::Beep(800, 300) } catch {}
        exit $buildExitCode
    }

    # Step 4: Zip oxidepad.exe and plugins (with all contents) into release/oxidepad_YYMMDD<a-z>.zip.
    $zipDateStamp = $now.ToString("yyMMdd")
    $zipPath = New-ReleaseArchive -ReleaseBuildDir $releaseBuildDir -OutputDir $outputDir -DateStamp $zipDateStamp
    Write-Host ""
    Write-Host "Successfully packaged release archive: $zipPath" -ForegroundColor Green
}
catch {
    Write-Host ""
    Write-Host "PACKAGING FAILED: $($_.Exception.Message)" -ForegroundColor Red
    try { [console]::Beep(800, 300) } catch {}
    exit 1
}
