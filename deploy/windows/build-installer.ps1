<#
.SYNOPSIS
    Build the compiled Windows executable (Nuitka) and production Inno Setup installer.

.DESCRIPTION
    End-to-end release build pipeline for Windows desktop distribution:
      1. Builds the React frontend (frontend/dist) via pnpm (unless -SkipFrontend).
      2. Generates build/windows/app.ico from frontend/dist/favicon.png.
      3. Compiles tray.py + app/ into native x64 code via Nuitka (--standalone).
      4. Compiles app/desktop/widgets/native/ into native Direct2D rd-widgets.exe via Cargo (unless -SkipWidgets).
      5. Packages the compiled bundle into dist/ResourceDashboard-Setup-<version>.exe
         via Inno Setup 6 (unless -SkipInstaller).

    One-time build PC prerequisites:
      - uv (Python 3.12+), Node 22+ & pnpm, and Rust (cargo) for rd-widgets.exe
      - Inno Setup 6: winget install JRSoftware.InnoSetup
      - C compiler: Nuitka uses MSVC if installed or auto-downloads portable MinGW64.

.EXAMPLE
    .\deploy\windows\build-installer.ps1
    .\deploy\windows\build-installer.ps1 -SkipFrontend
    .\deploy\windows\build-installer.ps1 -SkipInstaller
#>
[CmdletBinding()]
param(
    [switch]$SkipFrontend,
    [switch]$SkipWidgets,
    [switch]$SkipInstaller,
    [switch]$Clean,
    [string]$Version = "",
    [string]$IsccPath = ""
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"
$global:LASTEXITCODE = 0

$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..\..")).Path
$BuildDir = Join-Path $RepoRoot "build\windows"
$DistOutDir = Join-Path $RepoRoot "dist"
$FrontendDir = Join-Path $RepoRoot "frontend"
$FrontendDist = Join-Path $FrontendDir "dist"
$PyProjectPath = Join-Path $RepoRoot "pyproject.toml"
$InstallerIss = Join-Path $PSScriptRoot "installer.iss"
$MakeIconPy = Join-Path $PSScriptRoot "make_icon.py"

function Assert-LastExitCode([string]$StepName) {
    $code = Get-Variable -Name LASTEXITCODE -ValueOnly -ErrorAction SilentlyContinue
    if ($null -ne $code -and $code -ne 0) {
        throw "$StepName failed with exit code $code."
    }
    $global:LASTEXITCODE = 0
}

function Resolve-AppVersion([string]$Override) {
    if ($Override.Trim()) {
        return $Override.Trim()
    }
    $content = Get-Content -Path $PyProjectPath -Raw -Encoding UTF8
    if ($content -match '(?m)^\s*version\s*=\s*"([^"]+)"') {
        return $Matches[1].Trim()
    }
    throw "Could not read project.version from '$PyProjectPath'."
}

function ConvertTo-NumericVersion([string]$Ver) {
    $parts = ($Ver -replace '[^0-9.].*$', '').Split('.') | Where-Object { $_ -ne '' }
    $nums = @()
    for ($i = 0; $i -lt 4; $i++) {
        if ($i -lt $parts.Count) {
            $nums += [int]$parts[$i]
        } else {
            $nums += 0
        }
    }
    return ($nums -join '.')
}

function Find-Iscc([string]$Override) {
    if ($Override.Trim()) {
        if (-not (Test-Path $Override)) {
            throw "Inno Setup compiler not found at '$Override'."
        }
        return (Resolve-Path $Override).Path
    }
    $cmd = Get-Command iscc.exe -ErrorAction SilentlyContinue
    if ($cmd) {
        return $cmd.Source
    }
    $candidates = @(
        "C:\Program Files (x86)\Inno Setup 6\ISCC.exe",
        "C:\Program Files\Inno Setup 6\ISCC.exe",
        (Join-Path $env:LOCALAPPDATA "Programs\Inno Setup 6\ISCC.exe")
    )
    foreach ($candidate in $candidates) {
        if ($candidate -and (Test-Path $candidate)) {
            return $candidate
        }
    }
    throw "Inno Setup 6 (ISCC.exe) not found. Install it once via: winget install JRSoftware.InnoSetup"
}

$AppVersion = Resolve-AppVersion $Version
$VersionNumeric = ConvertTo-NumericVersion $AppVersion
Write-Host "==> Building Resource Dashboard v$AppVersion (Windows PE version $VersionNumeric)"

if (-not $SkipInstaller) {
    $IsccExe = Find-Iscc $IsccPath
    Write-Host "    Inno Setup compiler: $IsccExe"
}

if ($Clean -and (Test-Path $BuildDir)) {
    Write-Host "==> Cleaning previous build directory: $BuildDir"
    Remove-Item -Path $BuildDir -Recurse -Force
}

New-Item -ItemType Directory -Path $BuildDir -Force | Out-Null
New-Item -ItemType Directory -Path $DistOutDir -Force | Out-Null

# ── 1. Frontend build ────────────────────────────────────────────────────────
if (-not $SkipFrontend) {
    if (-not (Test-Path (Join-Path $FrontendDir "package.json"))) {
        throw "Frontend submodule is not checked out at '$FrontendDir'. Run: git submodule update --init --recursive"
    }
    Write-Host "==> Stage 1/5: Building React frontend..."
    Push-Location $FrontendDir
    try {
        & pnpm install --frozen-lockfile
        Assert-LastExitCode "pnpm install"
        & pnpm build
        Assert-LastExitCode "pnpm build"
    } finally {
        Pop-Location
    }
}

$DistIndex = Join-Path $FrontendDist "index.html"
if (-not (Test-Path $DistIndex)) {
    throw "Frontend build not found at '$DistIndex'. Run without -SkipFrontend first."
}

# ── 2. Icon & VERSION metadata ───────────────────────────────────────────────
Write-Host "==> Stage 2/5: Generating app icon and VERSION file..."
$FaviconPng = Join-Path $FrontendDist "favicon.png"
if (-not (Test-Path $FaviconPng)) {
    $FaviconPng = Join-Path $FrontendDir "public\favicon.png"
}
if (-not (Test-Path $FaviconPng)) {
    throw "Could not find favicon.png under frontend/dist or frontend/public."
}

$IconFile = Join-Path $BuildDir "app.ico"
$VersionFile = Join-Path $BuildDir "VERSION"
Set-Content -Path $VersionFile -Value $AppVersion -NoNewline -Encoding UTF8

Push-Location $RepoRoot
try {
    & uv run python $MakeIconPy $FaviconPng $IconFile
    Assert-LastExitCode "make_icon.py"

    # ── 3. Native compilation via Nuitka ─────────────────────────────────────
    Write-Host "==> Stage 3/5: Compiling ResourceDashboard.exe with Nuitka (--standalone)..."
    $NuitkaArgs = @(
        "run", "--group", "build", "python", "-m", "nuitka",
        "--standalone",
        "--assume-yes-for-downloads",
        "--output-dir=$BuildDir",
        "--output-filename=ResourceDashboard.exe",
        "--windows-console-mode=disable",
        "--windows-icon-from-ico=$IconFile",
        "--company-name=Resource Dashboard",
        "--product-name=Resource Dashboard",
        "--file-version=$VersionNumeric",
        "--product-version=$VersionNumeric",
        "--file-description=Resource Dashboard - Real-time Host Monitor",
        "--include-package=app",
        "--include-package=uvicorn",
        "--include-package=pynvml",
        "--include-data-dir=$FrontendDist=frontend/dist",
        "--include-data-file=$VersionFile=VERSION",
        (Join-Path $RepoRoot "tray.py")
    )
    & uv @NuitkaArgs
    Assert-LastExitCode "Nuitka compilation"
} finally {
    Pop-Location
}

$CompiledDistDir = Join-Path $BuildDir "tray.dist"
$CompiledExe = Join-Path $CompiledDistDir "ResourceDashboard.exe"
if (-not (Test-Path $CompiledExe)) {
    throw "Expected compiled executable not found at '$CompiledExe'."
}
Write-Host "    Compiled bundle ready: $CompiledDistDir"

# ── 4. Native Rust Desktop Widgets (rd-widgets.exe) ──────────────────────────
$WidgetsManifest = Join-Path $RepoRoot "app\desktop\widgets\native\Cargo.toml"
if (-not $SkipWidgets -and (Test-Path $WidgetsManifest)) {
    Write-Host "==> Stage 4/5: Compiling native Direct2D widgets (rd-widgets.exe) with Cargo..."
    & cargo build --release --manifest-path $WidgetsManifest
    Assert-LastExitCode "Cargo build (rd-widgets)"
    $BuiltWidgetsExe = Join-Path $RepoRoot "app\desktop\widgets\native\target\release\rd-widgets.exe"
    if (-not (Test-Path $BuiltWidgetsExe)) {
        throw "Expected compiled widgets binary not found at '$BuiltWidgetsExe'."
    }
    Copy-Item -Path $BuiltWidgetsExe -Destination (Join-Path $CompiledDistDir "rd-widgets.exe") -Force
    Write-Host "    Bundled rd-widgets.exe into $CompiledDistDir"
} else {
    $StaleWidgetsExe = Join-Path $CompiledDistDir "rd-widgets.exe"
    if (Test-Path $StaleWidgetsExe) {
        Remove-Item -Path $StaleWidgetsExe -Force
    }
    Write-Host "==> Stage 4/5: Skipped rd-widgets.exe build."
}

# ── 5. Inno Setup installer ──────────────────────────────────────────────────
if ($SkipInstaller) {
    Write-Host "==> Stage 5/5: Skipped Inno Setup (-SkipInstaller)."
    Write-Host "Done. Compiled executable: $CompiledExe"
    exit 0
}

Write-Host "==> Stage 5/5: Packaging Windows installer with Inno Setup..."
& $IsccExe `
    "/DAppVersion=$AppVersion" `
    "/DAppVersionNumeric=$VersionNumeric" `
    "/DSourceDir=$CompiledDistDir" `
    "/DOutputDir=$DistOutDir" `
    "/DIconFile=$IconFile" `
    $InstallerIss
Assert-LastExitCode "Inno Setup (ISCC)"

$SetupExe = Join-Path $DistOutDir "ResourceDashboard-Setup-$AppVersion.exe"
if (-not (Test-Path $SetupExe)) {
    throw "Expected installer not found at '$SetupExe'."
}
$SizeMb = [Math]::Round((Get-Item $SetupExe).Length / 1MB, 2)
Write-Host ""
Write-Host "Build succeeded!"
Write-Host "  Installer : $SetupExe ($SizeMb MB)"
Write-Host "  Version   : $AppVersion"
