param(
    [string]$OutDir = ""
)

$ErrorActionPreference = "Stop"

$root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
if ([string]::IsNullOrWhiteSpace($OutDir)) {
    $OutDir = Join-Path $root "dist\verified-tools"
}

# Pinned official upstream releases and their exact SHA-256 checksums.
$PinnedSources = @(
    @{
        Name   = "yt-dlp 2026.12.12"
        File   = "yt-dlp.exe"
        Urls   = @("https://github.com/yt-dlp/yt-dlp/releases/download/2026.12.12/yt-dlp.exe")
        Sha256 = "4ecf269cf8d492df9a1e5c8b52658a2b531bb18cb7739045229707fa3d8c76b6"
        Kind   = "direct"
    },
    @{
        Name   = "FFmpeg 9.1 (GyanD essentials)"
        File   = "ffmpeg-9.1-essentials_build.zip"
        Urls   = @("https://github.com/GyanD/codexffmpeg/releases/download/9.1/ffmpeg-9.1-essentials_build.zip")
        Sha256 = "b9bbbb3acece000cbeec994f856649354e52c773807841e78908374b24d658fd"
        Kind   = "ffmpeg-zip"
    },
    @{
        Name   = "ExifTool 13.69 (64-bit)"
        File   = "exiftool-13.69_64.zip"
        Urls   = @(
            "https://sourceforge.net/projects/exiftool/files/exiftool-13.69_64.zip/download",
            "https://exiftool.org/exiftool-13.69_64.zip"
        )
        Sha256 = "76a88a7bc13b0235b2d01f633cfb7964536ea9fe0dbafc2382a382b7d52d1c04"
        Kind   = "exiftool-zip"
    }
)

function Invoke-VerifiedDownload([string[]]$Urls, [string]$DestPath, [string]$ExpectedSha256) {
    if (Test-Path $DestPath) {
        $existing = (Get-FileHash -Path $DestPath -Algorithm SHA256).Hash.ToLowerInvariant()
        if ($existing -eq $ExpectedSha256.ToLowerInvariant()) {
            Write-Host "  = Using cached verified $(Split-Path -Leaf $DestPath)" -ForegroundColor DarkGray
            return
        }
        Remove-Item -Path $DestPath -Force
    }

    $lastError = $null
    foreach ($url in $Urls) {
        try {
            Write-Host "  -> Downloading $url" -ForegroundColor Cyan
            Invoke-WebRequest -Uri $url -OutFile $DestPath -UseBasicParsing -Headers @{ "User-Agent" = "AetherDrop-Release-Builder" }
            $actual = (Get-FileHash -Path $DestPath -Algorithm SHA256).Hash.ToLowerInvariant()
            if ($actual -ne $ExpectedSha256.ToLowerInvariant()) {
                Remove-Item -Path $DestPath -Force -ErrorAction SilentlyContinue
                throw "SHA-256 mismatch for ${url}: expected $ExpectedSha256, got $actual"
            }
            Write-Host "  + Verified SHA-256: $actual" -ForegroundColor Green
            return
        } catch {
            $lastError = $_
            Remove-Item -Path $DestPath -Force -ErrorAction SilentlyContinue
            Write-Warning "Failed from ${url}: $($_.Exception.Message)"
        }
    }
    throw "Could not download verified artifact $(Split-Path -Leaf $DestPath): $lastError"
}

$cacheDir = Join-Path $OutDir "_downloads"
$tmpExtract = Join-Path $OutDir "_extract"
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
New-Item -ItemType Directory -Force -Path $cacheDir | Out-Null

try {
    foreach ($item in $PinnedSources) {
        Write-Host "==> Fetching $($item.Name)..." -ForegroundColor Cyan
        $dlPath = Join-Path $cacheDir $item.File
        Invoke-VerifiedDownload $item.Urls $dlPath $item.Sha256

        switch ($item.Kind) {
            "direct" {
                Copy-Item -Path $dlPath -Destination (Join-Path $OutDir $item.File) -Force
            }
            "ffmpeg-zip" {
                if (Test-Path $tmpExtract) { Remove-Item -Recurse -Force $tmpExtract }
                Expand-Archive -Path $dlPath -DestinationPath $tmpExtract -Force
                foreach ($bin in @("ffmpeg.exe", "ffprobe.exe")) {
                    $found = Get-ChildItem -Path $tmpExtract -Recurse -Filter $bin | Select-Object -First 1
                    if (-not $found) { throw "Missing $bin inside $($item.File)" }
                    Copy-Item -Path $found.FullName -Destination (Join-Path $OutDir $bin) -Force
                }
            }
            "exiftool-zip" {
                if (Test-Path $tmpExtract) { Remove-Item -Recurse -Force $tmpExtract }
                Expand-Archive -Path $dlPath -DestinationPath $tmpExtract -Force
                $etExe = Get-ChildItem -Path $tmpExtract -Recurse -Filter "exiftool(-k).exe" | Select-Object -First 1
                if (-not $etExe) {
                    $etExe = Get-ChildItem -Path $tmpExtract -Recurse -Filter "exiftool.exe" | Select-Object -First 1
                }
                if (-not $etExe) { throw "Missing exiftool executable inside $($item.File)" }
                Copy-Item -Path $etExe.FullName -Destination (Join-Path $OutDir "ExifTool.exe") -Force

                $etFiles = Join-Path (Split-Path -Parent $etExe.FullName) "exiftool_files"
                if (Test-Path $etFiles) {
                    $dstFiles = Join-Path $OutDir "exiftool_files"
                    if (Test-Path $dstFiles) { Remove-Item -Recurse -Force $dstFiles }
                    Copy-Item -Path $etFiles -Destination $dstFiles -Recurse -Force
                }
            }
        }
    }

    # Emit SHA256SUMS.txt for the verified extracted tools consumed by package-release.ps1
    $lines = New-Object System.Collections.Generic.List[string]
    foreach ($bin in @("ffmpeg.exe", "ffprobe.exe", "ExifTool.exe", "yt-dlp.exe")) {
        $p = Join-Path $OutDir $bin
        if (-not (Test-Path $p)) {
            throw "Expected tool missing after extraction: $p"
        }
        $h = (Get-FileHash -Path $p -Algorithm SHA256).Hash.ToLowerInvariant()
        $lines.Add("$h  $bin")
    }
    $sumsFile = Join-Path $OutDir "SHA256SUMS.txt"
    Set-Content -Path $sumsFile -Value $lines -Encoding ascii
    Write-Host ""
    Write-Host "Verified tools ready in: $OutDir" -ForegroundColor Green
    Write-Host "Tool checksums written to: $sumsFile" -ForegroundColor Green
} finally {
    if (Test-Path $tmpExtract) { Remove-Item -Recurse -Force $tmpExtract -ErrorAction SilentlyContinue }
}
