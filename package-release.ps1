param(
    [switch]$Offline,
    [switch]$SkipBuild,
    [switch]$Installer,
    [string]$OutDir = ""
)

$ErrorActionPreference = "Stop"

# Refresh PATH so cargo + WinLibs MinGW tools are always found
$userPath = [Environment]::GetEnvironmentVariable("Path", "User")
$machPath = [Environment]::GetEnvironmentVariable("Path", "Machine")
$env:PATH = "$userPath;$machPath;$env:USERPROFILE\.cargo\bin"

$root = Split-Path -Parent $MyInvocation.MyCommand.Path
if ([string]::IsNullOrWhiteSpace($OutDir)) {
    $OutDir = Join-Path $root "dist\AetherDrop"
}

function Find-ToolBinary([string]$Name, [string[]]$ExtraDirs) {
    # 1. PATH
    $cmd = Get-Command $Name -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($cmd -and (Test-Path $cmd.Source)) {
        return $cmd.Source
    }
    # 2. Extra directories
    foreach ($d in $ExtraDirs) {
        if ($d -and (Test-Path $d)) {
            $candidate = Join-Path $d $Name
            if (Test-Path $candidate) { return $candidate }
        }
    }
    # 3. WinGet Packages
    $pkgs = Join-Path $env:LOCALAPPDATA "Microsoft\WinGet\Packages"
    if (Test-Path $pkgs) {
        $found = Get-ChildItem -Path $pkgs -Recurse -Filter $Name -ErrorAction SilentlyContinue | Select-Object -First 1
        if ($found) { return $found.FullName }
    }
    return $null
}

function Sync-BundledTools([string]$TargetToolsDir) {
    New-Item -ItemType Directory -Force -Path $TargetToolsDir | Out-Null

    # FFmpeg + FFprobe
    $ffExtra = @("C:\ffmpeg\bin", "C:\Program Files\ffmpeg\bin", "C:\ProgramData\chocolatey\bin")
    foreach ($bin in @("ffmpeg.exe", "ffprobe.exe")) {
        $src = Find-ToolBinary $bin $ffExtra
        if ($src) {
            $dst = Join-Path $TargetToolsDir $bin
            if (-not (Test-Path $dst) -or (Get-Item $dst).Length -ne (Get-Item $src).Length) {
                Copy-Item -Path $src -Destination $dst -Force
                Write-Host "  + Bundled $bin from $src"
            } else {
                Write-Host "  = $bin already up to date"
            }
        } else {
            Write-Warning "$bin was not found on this machine."
        }
    }

    # ExifTool + sibling exiftool_files folder
    $etExtra = @(
        (Join-Path $env:LOCALAPPDATA "Programs\ExifTool"),
        "C:\Tools",
        "C:\Program Files\ExifTool"
    )
    $etSrc = $null
    foreach ($n in @("ExifTool.exe", "exiftool.exe", "exiftool(-k).exe")) {
        $etSrc = Find-ToolBinary $n $etExtra
        if ($etSrc) { break }
    }
    if ($etSrc) {
        $etDst = Join-Path $TargetToolsDir "ExifTool.exe"
        Copy-Item -Path $etSrc -Destination $etDst -Force
        Write-Host "  + Bundled ExifTool.exe from $etSrc"

        $etFilesSrc = Join-Path (Split-Path -Parent $etSrc) "exiftool_files"
        if (Test-Path $etFilesSrc) {
            $etFilesDst = Join-Path $TargetToolsDir "exiftool_files"
            if (Test-Path $etFilesDst) { Remove-Item -Recurse -Force $etFilesDst }
            Copy-Item -Path $etFilesSrc -Destination $etFilesDst -Recurse -Force
            Write-Host "  + Bundled exiftool_files\"
        }
    } else {
        Write-Warning "ExifTool.exe was not found on this machine."
    }

    # yt-dlp (video/audio downloads for YouTube, Instagram, X, TikTok)
    $ytExtra = @(
        (Join-Path $root "dist\AetherDrop\tools"),
        (Join-Path $env:LOCALAPPDATA "AetherDrop\tools"),
        (Join-Path $env:LOCALAPPDATA "OrbitDrop\tools"),
        (Join-Path $env:USERPROFILE "scoop\shims"),
        "C:\ProgramData\chocolatey\bin",
        "C:\Tools",
        "C:\yt-dlp"
    )
    $ytSrc = Find-ToolBinary "yt-dlp.exe" $ytExtra
    if ($ytSrc) {
        $ytDst = Join-Path $TargetToolsDir "yt-dlp.exe"
        if ([System.IO.Path]::GetFullPath($ytSrc) -ieq [System.IO.Path]::GetFullPath($ytDst)) {
            Write-Host "  = yt-dlp.exe already in place"
        } elseif (-not (Test-Path $ytDst) -or (Get-Item $ytDst).Length -ne (Get-Item $ytSrc).Length) {
            Copy-Item -Path $ytSrc -Destination $ytDst -Force
            Write-Host "  + Bundled yt-dlp.exe from $ytSrc"
        } else {
            Write-Host "  = yt-dlp.exe already up to date"
        }
    } else {
        Write-Warning "yt-dlp.exe was not found on this machine."
    }

    # Optional OrbitDropCdr.exe
    $cdr = Get-ChildItem -Path (Split-Path -Parent $root) -Recurse -Filter "OrbitDropCdr.exe" -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($cdr) {
        Copy-Item -Path $cdr.FullName -Destination (Join-Path $TargetToolsDir "OrbitDropCdr.exe") -Force
        Write-Host "  + Bundled OrbitDropCdr.exe"
    }
}

Push-Location $root
try {
    if (-not $SkipBuild) {
        Write-Host "==> Building AetherDrop release binaries..." -ForegroundColor Cyan
        $cargoArgs = @("build", "-p", "aetherdrop-app", "-p", "aetherdrop-shellmenu", "--release")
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

    Write-Host "==> Syncing tools into target\release\tools..." -ForegroundColor Cyan
    Sync-BundledTools (Join-Path $releaseDir "tools")

    Write-Host "==> Packaging portable release into $OutDir..." -ForegroundColor Cyan
    New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
    Copy-Item -Path $exePath -Destination (Join-Path $OutDir "AetherDrop.exe") -Force
    $staleDll = Join-Path $OutDir "orbitdrop_shellmenu.dll"
    if (Test-Path $staleDll) {
        Remove-Item -Path $staleDll -Force
    }
    if (Test-Path $dllPath) {
        Copy-Item -Path $dllPath -Destination (Join-Path $OutDir "aetherdrop_shellmenu.dll") -Force
    }
    Sync-BundledTools (Join-Path $OutDir "tools")

    # Smoke-test bundled portable tools
    Write-Host "==> Verifying bundled portable tools..." -ForegroundColor Cyan
    $pFfmpeg = Join-Path $OutDir "tools\ffmpeg.exe"
    $pFfprobe = Join-Path $OutDir "tools\ffprobe.exe"
    $pExif = Join-Path $OutDir "tools\ExifTool.exe"
    $pYtdlp = Join-Path $OutDir "tools\yt-dlp.exe"

    if (Test-Path $pFfmpeg) {
        $v = (& $pFfmpeg -version | Select-Object -First 1)
        Write-Host "  [OK] $v" -ForegroundColor Green
    }
    if (Test-Path $pFfprobe) {
        $v = (& $pFfprobe -version | Select-Object -First 1)
        Write-Host "  [OK] $v" -ForegroundColor Green
    }
    if (Test-Path $pExif) {
        $v = (& $pExif -ver)
        Write-Host "  [OK] ExifTool v$v" -ForegroundColor Green
    }
    if (Test-Path $pYtdlp) {
        $v = (& $pYtdlp --version)
        Write-Host "  [OK] yt-dlp v$v" -ForegroundColor Green
    }

    $totalBytes = (Get-ChildItem -Path $OutDir -Recurse -File | Measure-Object -Property Length -Sum).Sum
    $totalMb = [Math]::Round($totalBytes / 1MB, 1)
    Write-Host ""
    Write-Host "Portable release ready: $OutDir ($totalMb MB)" -ForegroundColor Green

    if ($Installer) {
        Write-Host "==> Building Windows installer with Inno Setup 6..." -ForegroundColor Cyan
        $iscc = Find-ToolBinary "ISCC.exe" @(
            (Join-Path $env:LOCALAPPDATA "Programs\Inno Setup 6"),
            "C:\Program Files (x86)\Inno Setup 6",
            "C:\Program Files\Inno Setup 6"
        )
        if (-not $iscc) {
            throw "Inno Setup 6 (ISCC.exe) not found. Install it with: winget install JRSoftware.InnoSetup"
        }
        $issPath = Join-Path $root "installer\AetherDrop.iss"
        $distDir = Split-Path -Parent $OutDir
        & $iscc `
            "/DAppVersion=1.0.5" `
            "/DNumericVersion=1.0.5.0" `
            "/DSourceDir=$OutDir" `
            "/DOutputDir=$distDir" `
            $issPath
        if ($LASTEXITCODE -ne 0) {
            throw "ISCC.exe failed with exit code $LASTEXITCODE"
        }
        $setupExe = Join-Path $distDir "AetherDrop-1.0.5-win-x64-setup.exe"
        if (Test-Path $setupExe) {
            $setupMb = [Math]::Round((Get-Item $setupExe).Length / 1MB, 1)
            Write-Host "Installer ready: $setupExe ($setupMb MB)" -ForegroundColor Green
        }
    }
} finally {
    Pop-Location
}
