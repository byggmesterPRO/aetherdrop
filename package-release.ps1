param(
    [switch]$Offline,
    [switch]$SkipBuild,
    [switch]$Installer,
    [string]$OutDir = "",
    [string]$ToolsDir = "",
    [string]$ToolChecksums = ""
)

$ErrorActionPreference = "Stop"

# Refresh PATH so cargo + build tools are found
$userPath = [Environment]::GetEnvironmentVariable("Path", "User")
$machPath = [Environment]::GetEnvironmentVariable("Path", "Machine")
$env:PATH = "$userPath;$machPath;$env:USERPROFILE\.cargo\bin"

$root = Split-Path -Parent $MyInvocation.MyCommand.Path
if ([string]::IsNullOrWhiteSpace($OutDir)) {
    $OutDir = Join-Path $root "dist\AetherDrop"
}

# Read workspace version from Cargo.toml so installer metadata never drifts
$cargoToml = Get-Content -Path (Join-Path $root "Cargo.toml") -Raw
$appVersion = "1.0.6"
if ($cargoToml -match '(?m)^version\s*=\s*"([0-9]+\.[0-9]+\.[0-9]+)"') {
    $appVersion = $Matches[1]
}
$numericVersion = "$appVersion.0"

function Find-Iscc {
    $cmd = Get-Command "ISCC.exe" -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($cmd -and (Test-Path $cmd.Source)) {
        return $cmd.Source
    }
    foreach ($d in @(
        (Join-Path $env:LOCALAPPDATA "Programs\Inno Setup 6"),
        "C:\Program Files (x86)\Inno Setup 6",
        "C:\Program Files\Inno Setup 6"
    )) {
        $candidate = Join-Path $d "ISCC.exe"
        if (Test-Path $candidate) { return $candidate }
    }
    return $null
}

function Read-ChecksumMap([string]$Path) {
    $map = @{}
    foreach ($line in Get-Content -Path $Path) {
        $trimmed = $line.Trim()
        if ([string]::IsNullOrWhiteSpace($trimmed) -or $trimmed.StartsWith("#")) { continue }
        if ($trimmed -match '^([0-9a-fA-F]{64})\s+\*?(.+)$') {
            $map[$Matches[2].Trim()] = $Matches[1].ToLowerInvariant()
        } else {
            throw "Invalid SHA-256 checksum line in ${Path}: $trimmed"
        }
    }
    return $map
}

function Sync-VerifiedTools([string]$SourceToolsDir, [string]$ChecksumsPath, [string]$TargetToolsDir) {
    if ([string]::IsNullOrWhiteSpace($SourceToolsDir)) {
        return
    }
    if (-not (Test-Path $SourceToolsDir)) {
        throw "ToolsDir not found: $SourceToolsDir"
    }
    if ([string]::IsNullOrWhiteSpace($ChecksumsPath) -or -not (Test-Path $ChecksumsPath)) {
        throw "Refusing to bundle unverified third-party binaries. Provide -ToolChecksums with pinned SHA-256 digests."
    }

    $expected = Read-ChecksumMap $ChecksumsPath
    New-Item -ItemType Directory -Force -Path $TargetToolsDir | Out-Null

    foreach ($bin in @("ffmpeg.exe", "ffprobe.exe", "ExifTool.exe", "yt-dlp.exe")) {
        $src = Join-Path $SourceToolsDir $bin
        if (-not (Test-Path $src)) {
            continue
        }
        if (-not $expected.ContainsKey($bin)) {
            throw "Missing pinned SHA-256 checksum for $bin in $ChecksumsPath"
        }
        $actual = (Get-FileHash -Path $src -Algorithm SHA256).Hash.ToLowerInvariant()
        if ($actual -ne $expected[$bin]) {
            throw "SHA-256 mismatch for ${bin}: expected $($expected[$bin]), got $actual"
        }
        Copy-Item -Path $src -Destination (Join-Path $TargetToolsDir $bin) -Force
        Write-Host "  + Verified and bundled $bin (sha256:$actual)" -ForegroundColor Green

        if ($bin -eq "ExifTool.exe") {
            $etFilesSrc = Join-Path $SourceToolsDir "exiftool_files"
            if (Test-Path $etFilesSrc) {
                $etFilesDst = Join-Path $TargetToolsDir "exiftool_files"
                if (Test-Path $etFilesDst) { Remove-Item -Recurse -Force $etFilesDst }
                Copy-Item -Path $etFilesSrc -Destination $etFilesDst -Recurse -Force
                Write-Host "  + Bundled exiftool_files\"
            }
        }
    }
}

Push-Location $root
try {
    if (-not $SkipBuild) {
        Write-Host "==> Building AetherDrop v$appVersion release binaries (--locked)..." -ForegroundColor Cyan
        $cargoArgs = @("build", "-p", "aetherdrop-app", "-p", "aetherdrop-shellmenu", "--release", "--locked")
        if ($Offline) { $cargoArgs += "--offline" }
        & cargo @cargoArgs
        if ($LASTEXITCODE -ne 0) {
            throw "cargo build failed with exit code $LASTEXITCODE (if AetherDrop.exe is running, quit it from the tray first)."
        }
    }

    $releaseDir = Join-Path $root "target\release"
    $exePath = Join-Path $releaseDir "AetherDrop.exe"
    $dllPath = Join-Path $releaseDir "aetherdrop_shellmenu.dll"
    if (-not (Test-Path $exePath)) {
        throw "Release binary not found at $exePath"
    }

    Write-Host "==> Packaging release into $OutDir..." -ForegroundColor Cyan
    New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
    Copy-Item -Path $exePath -Destination (Join-Path $OutDir "AetherDrop.exe") -Force
    $staleDll = Join-Path $OutDir "orbitdrop_shellmenu.dll"
    if (Test-Path $staleDll) {
        Remove-Item -Path $staleDll -Force
    }
    if (Test-Path $dllPath) {
        Copy-Item -Path $dllPath -Destination (Join-Path $OutDir "aetherdrop_shellmenu.dll") -Force
    }

    if (-not [string]::IsNullOrWhiteSpace($ToolsDir)) {
        Write-Host "==> Verifying and bundling explicitly specified tools..." -ForegroundColor Cyan
        Sync-VerifiedTools $ToolsDir $ToolChecksums (Join-Path $OutDir "tools")
    }

    $distDir = Split-Path -Parent $OutDir
    $checksumLines = New-Object System.Collections.Generic.List[string]

    foreach ($artifact in @((Join-Path $OutDir "AetherDrop.exe"), (Join-Path $OutDir "aetherdrop_shellmenu.dll"))) {
        if (Test-Path $artifact) {
            $hash = (Get-FileHash -Path $artifact -Algorithm SHA256).Hash.ToLowerInvariant()
            $name = Split-Path -Leaf $artifact
            $checksumLines.Add("$hash  $name")
        }
    }

    $totalBytes = (Get-ChildItem -Path $OutDir -Recurse -File | Measure-Object -Property Length -Sum).Sum
    $totalMb = [Math]::Round($totalBytes / 1MB, 1)
    Write-Host ""
    Write-Host "Portable release ready: $OutDir ($totalMb MB)" -ForegroundColor Green

    if ($Installer) {
        Write-Host "==> Building Windows installer with Inno Setup 6..." -ForegroundColor Cyan
        $iscc = Find-Iscc
        if (-not $iscc) {
            throw "Inno Setup 6 (ISCC.exe) not found. Install it with: winget install JRSoftware.InnoSetup"
        }
        $issPath = Join-Path $root "installer\AetherDrop.iss"
        & $iscc `
            "/DAppVersion=$appVersion" `
            "/DNumericVersion=$numericVersion" `
            "/DSourceDir=$OutDir" `
            "/DOutputDir=$distDir" `
            $issPath
        if ($LASTEXITCODE -ne 0) {
            throw "ISCC.exe failed with exit code $LASTEXITCODE"
        }
        $setupExe = Join-Path $distDir "AetherDrop-$appVersion-win-x64-setup.exe"
        if (Test-Path $setupExe) {
            $setupMb = [Math]::Round((Get-Item $setupExe).Length / 1MB, 1)
            $setupHash = (Get-FileHash -Path $setupExe -Algorithm SHA256).Hash.ToLowerInvariant()
            $checksumLines.Add("$setupHash  AetherDrop-$appVersion-win-x64-setup.exe")
            Write-Host "Installer ready: $setupExe ($setupMb MB)" -ForegroundColor Green
        }
    }

    $sumsPath = Join-Path $distDir "SHA256SUMS.txt"
    Set-Content -Path $sumsPath -Value $checksumLines -Encoding ascii
    Write-Host "Checksums written to: $sumsPath" -ForegroundColor Green
} finally {
    Pop-Location
}
