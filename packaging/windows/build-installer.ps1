<#
.SYNOPSIS
Stages the MassOrca Windows installer payload and compiles massorca.iss with Inno Setup.

.DESCRIPTION
Prepares a clean staging directory holding massorca.exe, massorca-desktop.exe, bundled
remote-host resources, and massorca.ico, then invokes iscc.exe to build the per-user
Windows installer. Supports -DryRun so staging and Inno Setup arguments can be validated
on machines where Inno Setup (iscc.exe) is not installed.
#>
[CmdletBinding()]
param(
    [Parameter()]
    [string]$CliBinary,

    [Parameter()]
    [string]$DesktopBinary,

    [Parameter()]
    [string]$ResourcesDir,

    [Parameter()]
    [string]$IconFile,

    [Parameter()]
    [string]$StagingDir,

    [Parameter()]
    [string]$OutputDir,

    [Parameter()]
    [string]$Version,

    [Parameter()]
    [string]$OutputBaseFilename = 'massorca-windows-setup',

    [Parameter()]
    [string]$IsccPath,

    [Parameter()]
    [switch]$DryRun
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

function Get-WorkspaceVersion {
    param([string]$CargoTomlPath)

    if (-not (Test-Path -LiteralPath $CargoTomlPath -PathType Leaf)) {
        throw "Cargo.toml not found at '$CargoTomlPath'."
    }
    $content = Get-Content -LiteralPath $CargoTomlPath -Raw
    if ($content -match '(?ms)\[workspace\.package\].*?^\s*version\s*=\s*"([^"]+)"') {
        return $Matches[1]
    }
    throw "Could not read [workspace.package] version from '$CargoTomlPath'."
}

function Resolve-IsccExecutable {
    param([string]$ExplicitPath)

    if ($ExplicitPath) {
        if (Test-Path -LiteralPath $ExplicitPath -PathType Leaf) {
            return (Resolve-Path -LiteralPath $ExplicitPath).Path
        }
        return $null
    }

    $fromPath = Get-Command -Name 'iscc.exe', 'iscc' -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($fromPath) {
        return $fromPath.Source
    }

    $candidates = @(
        (Join-Path ${env:ProgramFiles(x86)} 'Inno Setup 6\ISCC.exe'),
        (Join-Path $env:ProgramFiles 'Inno Setup 6\ISCC.exe'),
        (Join-Path $env:LOCALAPPDATA 'Programs\Inno Setup 6\ISCC.exe')
    ) | Where-Object { $_ -and (Test-Path -LiteralPath $_ -PathType Leaf) }

    return ($candidates | Select-Object -First 1)
}

$RepoRoot = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..\..')).Path
$IssFile = Join-Path $PSScriptRoot 'massorca.iss'

if (-not $Version) {
    $Version = Get-WorkspaceVersion -CargoTomlPath (Join-Path $RepoRoot 'Cargo.toml')
}
if (-not $CliBinary) {
    $CliBinary = Join-Path $RepoRoot 'target\release\massorca.exe'
}
if (-not $DesktopBinary) {
    $DesktopBinary = Join-Path $RepoRoot 'target\release\massorca-desktop.exe'
}
if (-not $ResourcesDir) {
    $ResourcesDir = Join-Path $RepoRoot 'bundle\resources'
}
if (-not $IconFile) {
    $IconFile = Join-Path $RepoRoot 'crates\desktop\resources\windows\massorca.ico'
}
if (-not $StagingDir) {
    $StagingDir = Join-Path $RepoRoot 'dist\windows-installer-staging'
}
if (-not $OutputDir) {
    $OutputDir = Join-Path $RepoRoot 'dist\windows-installer'
}

foreach ($requiredFile in @(
    @{ Label = 'massorca.iss'; Path = $IssFile },
    @{ Label = 'CliBinary'; Path = $CliBinary },
    @{ Label = 'DesktopBinary'; Path = $DesktopBinary },
    @{ Label = 'IconFile'; Path = $IconFile }
)) {
    if (-not (Test-Path -LiteralPath $requiredFile.Path -PathType Leaf)) {
        throw "Required $($requiredFile.Label) file not found at '$($requiredFile.Path)'."
    }
}

if (-not (Test-Path -LiteralPath $ResourcesDir -PathType Container)) {
    throw "Required ResourcesDir directory not found at '$ResourcesDir'."
}

$ResolvedCli = (Resolve-Path -LiteralPath $CliBinary).Path
$ResolvedDesktop = (Resolve-Path -LiteralPath $DesktopBinary).Path
$ResolvedResources = (Resolve-Path -LiteralPath $ResourcesDir).Path
$ResolvedIcon = (Resolve-Path -LiteralPath $IconFile).Path
$ResolvedIss = (Resolve-Path -LiteralPath $IssFile).Path

if (Test-Path -LiteralPath $StagingDir) {
    Remove-Item -LiteralPath $StagingDir -Recurse -Force
}
$StagedResources = Join-Path $StagingDir 'resources'
New-Item -ItemType Directory -Path $StagedResources -Force | Out-Null
New-Item -ItemType Directory -Path $OutputDir -Force | Out-Null

$ResolvedStaging = (Resolve-Path -LiteralPath $StagingDir).Path
$ResolvedOutput = (Resolve-Path -LiteralPath $OutputDir).Path

Copy-Item -LiteralPath $ResolvedCli -Destination (Join-Path $ResolvedStaging 'massorca.exe') -Force
Copy-Item -LiteralPath $ResolvedDesktop -Destination (Join-Path $ResolvedStaging 'massorca-desktop.exe') -Force
Copy-Item -LiteralPath $ResolvedIcon -Destination (Join-Path $ResolvedStaging 'massorca.ico') -Force
Copy-Item -Path (Join-Path $ResolvedResources '*') -Destination $StagedResources -Recurse -Force

$ExpectedStaged = @(
    (Join-Path $ResolvedStaging 'massorca.exe'),
    (Join-Path $ResolvedStaging 'massorca-desktop.exe'),
    (Join-Path $ResolvedStaging 'massorca.ico')
)
foreach ($staged in $ExpectedStaged) {
    if (-not (Test-Path -LiteralPath $staged -PathType Leaf)) {
        throw "Staging verification failed: missing '$staged'."
    }
}

$IsccArgs = @(
    "/DAppVersion=$Version",
    "/DStagingDir=$ResolvedStaging",
    "/DOutputDir=$ResolvedOutput",
    "/DOutputBaseFilename=$OutputBaseFilename",
    $ResolvedIss
)

$ResolvedIscc = Resolve-IsccExecutable -ExplicitPath $IsccPath
$InstallerPath = Join-Path $ResolvedOutput "$OutputBaseFilename.exe"

if ($DryRun) {
    Write-Output "Dry-run staging succeeded."
    Write-Output "Version: $Version"
    Write-Output "StagingDir: $ResolvedStaging"
    Write-Output "OutputDir: $ResolvedOutput"
    Write-Output "ExpectedInstaller: $InstallerPath"
    Write-Output "ISCC: $(if ($ResolvedIscc) { $ResolvedIscc } else { '<not installed>' })"
    Write-Output "Command: iscc $($IsccArgs -join ' ')"
    exit 0
}

if (-not $ResolvedIscc) {
    throw "Inno Setup compiler (iscc.exe) not found. Install Inno Setup 6, pass -IsccPath, or use -DryRun to validate staging."
}

& $ResolvedIscc @IsccArgs
if ($LASTEXITCODE -ne 0) {
    throw "iscc.exe failed with exit code $LASTEXITCODE."
}

if (-not (Test-Path -LiteralPath $InstallerPath -PathType Leaf)) {
    throw "Expected installer was not created at '$InstallerPath'."
}

$Hash = (Get-FileHash -LiteralPath $InstallerPath -Algorithm SHA256).Hash.ToLowerInvariant()
Write-Output "Built installer: $InstallerPath"
Write-Output "SHA256: $Hash"
