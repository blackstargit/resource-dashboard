<#
.SYNOPSIS
    Install or uninstall Resource Dashboard as a Windows GUI system-tray startup task.

.DESCRIPTION
    Registers a Windows Scheduled Task ("ResourceDashboard-GUI") that runs
    automatically when the current user logs in, hosting the dashboard server
    silently in the Windows system tray (.venv\Scripts\pythonw.exe tray.py).

    No Administrator privileges are required unless you pass -Elevated.

.EXAMPLE
    .\deploy\windows\install-gui.ps1
    .\deploy\windows\install-gui.ps1 -StartNow
    .\deploy\windows\install-gui.ps1 -Elevated
    .\deploy\windows\install-gui.ps1 -Uninstall
#>
[CmdletBinding()]
param(
    [string]$TaskName = "ResourceDashboard-GUI",
    [switch]$Elevated,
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
$TrayPy = Join-Path $RepoRoot "tray.py"
$EnvFile = Join-Path $RepoRoot ".env"
$DistIndex = Join-Path $RepoRoot "frontend\dist\index.html"

if (-not (Test-Path $PythonW)) {
    throw "Virtual environment not found at '$PythonW'. Run 'uv sync' from '$RepoRoot' first."
}
if (-not (Test-Path $TrayPy)) {
    throw "Tray entry point not found at '$TrayPy'."
}
if (-not (Test-Path $EnvFile)) {
    throw "Missing '$EnvFile'. Copy .env.example to .env and set ADMIN_USERNAME / ADMIN_PASSWORD first."
}
if (-not (Test-Path $DistIndex)) {
    Write-Warning "Frontend build not found at '$DistIndex'. Run 'cd frontend; pnpm install; pnpm build' so '/' serves the UI."
}

$CurrentUser = [System.Security.Principal.WindowsIdentity]::GetCurrent().Name

$Action = New-ScheduledTaskAction `
    -Execute $PythonW `
    -Argument "`"$TrayPy`"" `
    -WorkingDirectory $RepoRoot

$Trigger = New-ScheduledTaskTrigger -AtLogOn -User $CurrentUser

$RunLevel = if ($Elevated) { "Highest" } else { "Limited" }
$Principal = New-ScheduledTaskPrincipal `
    -UserId $CurrentUser `
    -LogonType Interactive `
    -RunLevel $RunLevel

$Settings = New-ScheduledTaskSettingsSet `
    -AllowStartIfOnBatteries `
    -DontStopIfGoingOnBatteries `
    -StartWhenAvailable `
    -ExecutionTimeLimit ([TimeSpan]::Zero) `
    -MultipleInstances IgnoreNew

Register-ScheduledTask `
    -TaskName $TaskName `
    -Action $Action `
    -Trigger $Trigger `
    -Principal $Principal `
    -Settings $Settings `
    -Description "Resource Dashboard GUI system tray host monitor (auto-starts at logon)." `
    -Force | Out-Null

Write-Host "Installed scheduled task '$TaskName' (runs at logon for $CurrentUser, level: $RunLevel)."
Write-Host "Logs will be written to: $(Join-Path $RepoRoot 'data\dashboard.log')"

if ($StartNow) {
    Start-ScheduledTask -TaskName $TaskName
    Write-Host "Started '$TaskName' — check your system tray."
} else {
    Write-Host "Start it now with: Start-ScheduledTask -TaskName '$TaskName'"
}
