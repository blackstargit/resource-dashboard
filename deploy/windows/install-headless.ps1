<#
.SYNOPSIS
    Install or uninstall Resource Dashboard as a headless Windows startup task.

.DESCRIPTION
    Registers a Windows Scheduled Task ("ResourceDashboard-Headless") that runs
    at system boot (before any user logs in, with no console window) using
    .venv\Scripts\pythonw.exe main.py.

    Run from an elevated (Administrator) PowerShell prompt.

.EXAMPLE
    .\deploy\windows\install-headless.ps1
    .\deploy\windows\install-headless.ps1 -StartNow
    .\deploy\windows\install-headless.ps1 -Uninstall
#>
[CmdletBinding()]
param(
    [string]$TaskName = "ResourceDashboard-Headless",
    [string]$RunAs = "SYSTEM",
    [switch]$StartNow,
    [switch]$Uninstall
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

if ($Uninstall) {
    $existing = Get-ScheduledTask -TaskName $TaskName -ErrorAction SilentlyContinue
    if ($null -eq $existing) {
        Write-Host "Task '$TaskName' is not installed."
        exit 0
    }
    Stop-ScheduledTask -TaskName $TaskName -ErrorAction SilentlyContinue
    Unregister-ScheduledTask -TaskName $TaskName -Confirm:$false
    Write-Host "Removed scheduled task '$TaskName'."
    exit 0
}

$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..\..")).Path
$PythonW = Join-Path $RepoRoot ".venv\Scripts\pythonw.exe"
$MainPy = Join-Path $RepoRoot "main.py"
$EnvFile = Join-Path $RepoRoot ".env"
$DistIndex = Join-Path $RepoRoot "frontend\dist\index.html"

if (-not (Test-Path $PythonW)) {
    throw "Virtual environment not found at '$PythonW'. Run 'uv sync' from '$RepoRoot' first."
}
if (-not (Test-Path $MainPy)) {
    throw "Entry point not found at '$MainPy'."
}
if (-not (Test-Path $EnvFile)) {
    throw "Missing '$EnvFile'. Copy .env.example to .env and set ADMIN_USERNAME / ADMIN_PASSWORD first."
}
if (-not (Test-Path $DistIndex)) {
    Write-Warning "Frontend build not found at '$DistIndex'. Run 'cd frontend; pnpm install; pnpm build' so '/' serves the UI."
}

$Action = New-ScheduledTaskAction `
    -Execute $PythonW `
    -Argument "`"$MainPy`"" `
    -WorkingDirectory $RepoRoot

$Trigger = New-ScheduledTaskTrigger -AtStartup

$Principal = New-ScheduledTaskPrincipal `
    -UserId $RunAs `
    -LogonType ServiceAccount `
    -RunLevel Highest

$Settings = New-ScheduledTaskSettingsSet `
    -AllowStartIfOnBatteries `
    -DontStopIfGoingOnBatteries `
    -StartWhenAvailable `
    -ExecutionTimeLimit ([TimeSpan]::Zero) `
    -RestartCount 3 `
    -RestartInterval (New-TimeSpan -Minutes 1) `
    -MultipleInstances IgnoreNew

Register-ScheduledTask `
    -TaskName $TaskName `
    -Action $Action `
    -Trigger $Trigger `
    -Principal $Principal `
    -Settings $Settings `
    -Description "Resource Dashboard headless host monitor (auto-starts at boot)." `
    -Force | Out-Null

Write-Host "Installed scheduled task '$TaskName' (runs at startup as $RunAs)."
Write-Host "Logs will be written to: $(Join-Path $RepoRoot 'data\dashboard.log')"

if ($StartNow) {
    Start-ScheduledTask -TaskName $TaskName
    Write-Host "Started '$TaskName'."
} else {
    Write-Host "Start it now with: Start-ScheduledTask -TaskName '$TaskName'"
}
