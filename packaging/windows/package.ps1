<#
.SYNOPSIS
    Stages `komma.exe` + `komma-llm.exe` and builds the Windows Inno Setup installer.
.EXAMPLE
    .\packaging\windows\package.ps1 -Arch x64 -Version 0.2.0 -BinDir target\x86_64-pc-windows-msvc\release
#>
param(
    [Parameter(Mandatory = $true)]
    [ValidateSet("x64", "arm64")]
    [string]$Arch,

    [Parameter(Mandatory = $true)]
    [ValidatePattern('\A[0-9]+\.[0-9]+\.[0-9]+([.-][0-9A-Za-z.-]+)?\z')]
    [string]$Version,

    [Parameter(Mandatory = $true)]
    [string]$BinDir,

    [string]$OutDir = "dist"
)

$ErrorActionPreference = "Stop"

$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..\..")).Path
$ResolvedBinDir = (Resolve-Path $BinDir).Path
$ResolvedOutDir = if ([System.IO.Path]::IsPathRooted($OutDir)) { $OutDir } else { Join-Path $RepoRoot $OutDir }
$StageDir = Join-Path $ResolvedOutDir "stage-windows-$Arch"

New-Item -ItemType Directory -Force -Path $ResolvedOutDir | Out-Null
if (Test-Path $StageDir) {
    Remove-Item -Recurse -Force $StageDir
}
New-Item -ItemType Directory -Force -Path $StageDir | Out-Null

$KommaExe = Join-Path $ResolvedBinDir "komma.exe"
$LlmExe = Join-Path $ResolvedBinDir "komma-llm.exe"

if (-not (Test-Path $KommaExe)) { throw "Missing $KommaExe" }
if (-not (Test-Path $LlmExe)) { throw "Missing $LlmExe" }

Copy-Item $KommaExe (Join-Path $StageDir "komma.exe")
Copy-Item $LlmExe (Join-Path $StageDir "komma-llm.exe")

# Copy any sidecar DLLs emitted next to the release binaries (if any).
Get-ChildItem -Path $ResolvedBinDir -Filter "*.dll" -File -ErrorAction SilentlyContinue | ForEach-Object {
    Copy-Item $_.FullName (Join-Path $StageDir $_.Name)
}

# Locate Inno Setup compiler (ISCC.exe)
$Iscc = Get-Command iscc.exe -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Source
if (-not $Iscc) {
    $Candidates = @(
        "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe",
        "${env:ProgramFiles}\Inno Setup 6\ISCC.exe"
    )
    foreach ($c in $Candidates) {
        if (Test-Path $c) { $Iscc = $c; break }
    }
}
if (-not $Iscc) {
    throw "Inno Setup 6 (ISCC.exe) not found. Install it via: choco install innosetup -y"
}

$IssPath = Join-Path $PSScriptRoot "komma.iss"
Write-Host "Building Komma-Setup-windows-$Arch.exe (v$Version)..."
& $Iscc "/DAppVersion=$Version" "/DAppArch=$Arch" "/DStageDir=$StageDir" "/DOutDir=$ResolvedOutDir" $IssPath
if ($LASTEXITCODE -ne 0) {
    throw "ISCC.exe failed with exit code $LASTEXITCODE"
}

$InstallerPath = Join-Path $ResolvedOutDir "Komma-Setup-windows-$Arch.exe"
if (-not (Test-Path $InstallerPath)) {
    throw "Expected installer not found at $InstallerPath"
}

$Hash = (Get-FileHash -Algorithm SHA256 $InstallerPath).Hash.ToLowerInvariant()
Set-Content -Path "$InstallerPath.sha256" -Value "$Hash  Komma-Setup-windows-$Arch.exe" -NoNewline

# Clean up staging folder so dist/ only contains distributable artifacts
Remove-Item -Recurse -Force $StageDir

Write-Host "Created $InstallerPath (sha256: $Hash)"
