<#
.SYNOPSIS
    Installs or uninstalls Nookim on Windows for the current user.

.DESCRIPTION
    Windows PowerShell 5.1 compatible user-level installer (no admin required).
    Install:
      - Stops running nookim-app processes cleanly.
      - Copies nookim-app.exe into -InstallDir (default: %LOCALAPPDATA%\Nookim\bin).
      - Creates Start Menu shortcut %APPDATA%\Microsoft\Windows\Start Menu\Programs\Nookim.lnk.
      - Optionally registers HKCU\Software\Microsoft\Windows\CurrentVersion\Run\Nookim (-EnableAutoStart).
      - Launches Nookim unless -NoLaunch is specified.
    Uninstall (-Uninstall):
      - Stops running nookim-app processes.
      - Removes Start Menu shortcut, HKCU Run entry, and -InstallDir.
      - Preserves user config and data in %LOCALAPPDATA%\Nookim\config by default.
#>
[CmdletBinding()]
param(
    [string]$InstallDir = "$env:LOCALAPPDATA\Nookim\bin",
    [switch]$EnableAutoStart,
    [switch]$NoLaunch,
    [switch]$Uninstall
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

function Stop-AllNookimProcesses {
    $procs = @(Get-Process -Name 'nookim-app' -ErrorAction SilentlyContinue)
    if ($procs.Count -eq 0) {
        return
    }

    Write-Host "[install] Stopping $($procs.Count) running nookim-app process(es)..."
    foreach ($proc in $procs) {
        try {
            if ($proc.MainWindowHandle -ne [IntPtr]::Zero) {
                $null = $proc.CloseMainWindow()
            }
        }
        catch {
            # Ignore window close errors and force stop below if still alive.
        }
    }

    Start-Sleep -Milliseconds 500

    $remaining = @(Get-Process -Name 'nookim-app' -ErrorAction SilentlyContinue)
    foreach ($proc in $remaining) {
        Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue
    }

    $deadline = (Get-Date).AddSeconds(5)
    while ((Get-Date) -lt $deadline) {
        $alive = @(Get-Process -Name 'nookim-app' -ErrorAction SilentlyContinue)
        if ($alive.Count -eq 0) {
            break
        }
        Start-Sleep -Milliseconds 150
    }
}

function Resolve-SourceBinary {
    param(
        [Parameter(Mandatory = $true)]
        [string]$ScriptDir
    )

    $candidates = @(
        (Join-Path $ScriptDir 'nookim-app.exe'),
        (Join-Path (Join-Path (Join-Path (Split-Path -Parent $ScriptDir) 'target') 'release') 'nookim-app.exe'),
        (Join-Path (Join-Path (Get-Location).Path 'target\release') 'nookim-app.exe')
    )

    foreach ($candidate in $candidates) {
        if (Test-Path -LiteralPath $candidate) {
            return (Resolve-Path -LiteralPath $candidate).Path
        }
    }

    throw (
        "Could not locate nookim-app.exe beside this script or in target\release\nookim-app.exe. " +
        "Build first with 'cargo build --release -p nookim-app' or run 'scripts\package-windows.ps1'."
    )
}

$scriptDir = $PSScriptRoot
if ([string]::IsNullOrEmpty($scriptDir)) {
    $scriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
}

$startMenuPrograms = Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu\Programs'
$shortcutPath = Join-Path $startMenuPrograms 'Nookim.lnk'
$runKeyPath = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
$runValueName = 'Nookim'
$dataDir = Join-Path $env:LOCALAPPDATA 'Nookim'
$configDir = Join-Path $dataDir 'config'

if ($Uninstall) {
    Stop-AllNookimProcesses

    if (Test-Path -LiteralPath $shortcutPath) {
        Remove-Item -LiteralPath $shortcutPath -Force
        Write-Host "[uninstall] Removed Start Menu shortcut: $shortcutPath"
    }

    if (Test-Path -LiteralPath $runKeyPath) {
        $existingRun = Get-ItemProperty -LiteralPath $runKeyPath -Name $runValueName -ErrorAction SilentlyContinue
        if ($null -ne $existingRun) {
            Remove-ItemProperty -LiteralPath $runKeyPath -Name $runValueName -ErrorAction SilentlyContinue
            Write-Host "[uninstall] Removed HKCU Run entry: $runValueName"
        }
    }

    if (Test-Path -LiteralPath $InstallDir) {
        Remove-Item -LiteralPath $InstallDir -Recurse -Force
        Write-Host "[uninstall] Removed install directory: $InstallDir"
    }
    else {
        Write-Host "[uninstall] Install directory not found (nothing to remove): $InstallDir"
    }

    Write-Host ''
    Write-Host 'Nookim has been uninstalled.'
    Write-Host "User config and local data were preserved at: $dataDir"
    Write-Host "  Config dir   : $configDir"
    Write-Host "  Clipboard DB : $(Join-Path $dataDir 'modules\builtin.clipboard\history.db')"
    Write-Host 'Delete the directory above manually if you want a full cleanup.'
    return
}

$sourceExe = Resolve-SourceBinary -ScriptDir $scriptDir

Stop-AllNookimProcesses

if (-not (Test-Path -LiteralPath $InstallDir)) {
    New-Item -ItemType Directory -Path $InstallDir -Force | Out-Null
}

$installedExe = Join-Path $InstallDir 'nookim-app.exe'
$sameFile = $false
if (Test-Path -LiteralPath $installedExe) {
    $resolvedDest = (Resolve-Path -LiteralPath $installedExe).Path
    if ([string]::Equals($sourceExe, $resolvedDest, [System.StringComparison]::OrdinalIgnoreCase)) {
        $sameFile = $true
    }
}

if (-not $sameFile) {
    Copy-Item -LiteralPath $sourceExe -Destination $installedExe -Force
    Write-Host "[install] Copied binary to: $installedExe"
}
else {
    Write-Host "[install] Binary already in place: $installedExe"
}

if (-not (Test-Path -LiteralPath $startMenuPrograms)) {
    New-Item -ItemType Directory -Path $startMenuPrograms -Force | Out-Null
}

$wsh = New-Object -ComObject WScript.Shell
$shortcut = $wsh.CreateShortcut($shortcutPath)
$shortcut.TargetPath = $installedExe
$shortcut.WorkingDirectory = $InstallDir
$shortcut.IconLocation = "$installedExe,0"
$shortcut.Description = 'Nookim Desktop Workspace'
$shortcut.Save()
Write-Host "[install] Created Start Menu shortcut: $shortcutPath"

if ($EnableAutoStart) {
    if (-not (Test-Path -LiteralPath $runKeyPath)) {
        New-Item -Path $runKeyPath -Force | Out-Null
    }
    Set-ItemProperty -LiteralPath $runKeyPath -Name $runValueName -Value "`"$installedExe`""
    Write-Host "[install] Enabled auto-start (HKCU Run\$runValueName)."
}

Write-Host ''
Write-Host 'Nookim installation complete:'
Write-Host "  Binary       : $installedExe"
Write-Host "  Start Menu   : $shortcutPath"
Write-Host "  AutoStart    : $(if ($EnableAutoStart) { 'Enabled' } else { 'Unchanged' })"
Write-Host "  Data Dir     : $dataDir"

if (-not $NoLaunch) {
    Write-Host '[install] Launching Nookim...'
    Start-Process -FilePath $installedExe -WorkingDirectory $InstallDir
}
else {
    Write-Host '[install] Skipping launch (-NoLaunch).'
}
