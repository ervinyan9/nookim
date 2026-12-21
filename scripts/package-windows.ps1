<#
.SYNOPSIS
    Builds and packages Nookim for Windows (x64) into dist\nookim-windows-x64.zip.

.DESCRIPTION
    Windows PowerShell 5.1 compatible packaging script:
      1. Stops any running nookim-app process that is locking target\release\nookim-app.exe.
      2. Runs `cargo test --workspace` unless -SkipTests is passed.
      3. Runs `cargo build --release -p nookim-app`.
      4. Stages dist\nookim-windows-x64\ with nookim-app.exe, install.ps1, and migration-guide.md.
      5. Generates dist\nookim-windows-x64.zip and dist\nookim-windows-x64.sha256.txt.
#>
[CmdletBinding()]
param(
    [switch]$SkipTests
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

function Stop-LockingNookimProcess {
    param(
        [Parameter(Mandatory = $true)]
        [string]$TargetBinaryPath
    )

    $procs = @(Get-Process -Name 'nookim-app' -ErrorAction SilentlyContinue)
    if ($procs.Count -eq 0) {
        return
    }

    $resolvedTarget = $null
    if (Test-Path -LiteralPath $TargetBinaryPath) {
        $resolvedTarget = (Resolve-Path -LiteralPath $TargetBinaryPath).Path
    }

    $locking = @()
    foreach ($proc in $procs) {
        $procPath = $null
        try {
            $procPath = $proc.Path
        }
        catch {
            $procPath = $null
        }

        if ($null -ne $resolvedTarget -and $null -ne $procPath) {
            if ([string]::Equals($procPath, $resolvedTarget, [System.StringComparison]::OrdinalIgnoreCase)) {
                $locking += $proc
            }
        }
        elseif ($null -ne $resolvedTarget -and $null -eq $procPath) {
            # If process path cannot be queried while target binary already exists, stop cautiously to avoid lock.
            $locking += $proc
        }
    }

    if ($locking.Count -eq 0) {
        return
    }

    Write-Host "[package] Stopping $($locking.Count) running nookim-app process(es) locking build target..."
    foreach ($proc in $locking) {
        try {
            if ($proc.MainWindowHandle -ne [IntPtr]::Zero) {
                $null = $proc.CloseMainWindow()
            }
        }
        catch {
            # Ignore window close errors and fall back to Stop-Process below.
        }
    }

    Start-Sleep -Milliseconds 500

    foreach ($proc in $locking) {
        if (-not $proc.HasExited) {
            Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue
        }
    }

    foreach ($proc in $locking) {
        try {
            $null = $proc.WaitForExit(5000)
        }
        catch {
            # Process already gone.
        }
    }
}

$scriptDir = $PSScriptRoot
if ([string]::IsNullOrEmpty($scriptDir)) {
    $scriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
}
$repoRoot = Split-Path -Parent $scriptDir

$targetExe = Join-Path (Join-Path (Join-Path $repoRoot 'target') 'release') 'nookim-app.exe'
$installScriptSrc = Join-Path (Join-Path $repoRoot 'scripts') 'install-windows.ps1'
$migrationGuideSrc = Join-Path (Join-Path $repoRoot 'docs') 'migration-guide.md'

$distDir = Join-Path $repoRoot 'dist'
$stageDir = Join-Path $distDir 'nookim-windows-x64'
$zipPath = Join-Path $distDir 'nookim-windows-x64.zip'
$shaPath = Join-Path $distDir 'nookim-windows-x64.sha256.txt'

Push-Location -LiteralPath $repoRoot
try {
    Stop-LockingNookimProcess -TargetBinaryPath $targetExe

    if (-not $SkipTests) {
        Write-Host '[package] Running cargo test --workspace...'
        & cargo test --workspace
        if ($LASTEXITCODE -ne 0) {
            throw "cargo test --workspace failed with exit code $LASTEXITCODE."
        }
    }
    else {
        Write-Host '[package] Skipping tests (-SkipTests).'
    }

    Write-Host '[package] Building release binary (cargo build --release -p nookim-app)...'
    & cargo build --release -p nookim-app
    if ($LASTEXITCODE -ne 0) {
        throw "cargo build --release -p nookim-app failed with exit code $LASTEXITCODE."
    }

    foreach ($required in @($targetExe, $installScriptSrc, $migrationGuideSrc)) {
        if (-not (Test-Path -LiteralPath $required)) {
            throw "Required file not found: $required"
        }
    }

    if (-not (Test-Path -LiteralPath $distDir)) {
        New-Item -ItemType Directory -Path $distDir -Force | Out-Null
    }

    if (Test-Path -LiteralPath $stageDir) {
        Remove-Item -LiteralPath $stageDir -Recurse -Force
    }
    New-Item -ItemType Directory -Path $stageDir -Force | Out-Null

    Write-Host "[package] Staging artifacts into $stageDir..."
    Copy-Item -LiteralPath $targetExe -Destination (Join-Path $stageDir 'nookim-app.exe') -Force
    Copy-Item -LiteralPath $installScriptSrc -Destination (Join-Path $stageDir 'install.ps1') -Force
    Copy-Item -LiteralPath $migrationGuideSrc -Destination (Join-Path $stageDir 'migration-guide.md') -Force

    if (Test-Path -LiteralPath $zipPath) {
        Remove-Item -LiteralPath $zipPath -Force
    }

    Write-Host "[package] Creating archive $zipPath..."
    Compress-Archive -Path $stageDir -DestinationPath $zipPath -Force

    $hashResult = Get-FileHash -LiteralPath $zipPath -Algorithm SHA256
    $zipFileName = Split-Path -Leaf $zipPath
    $hashLine = "$($hashResult.Hash.ToLowerInvariant())  $zipFileName"
    Set-Content -LiteralPath $shaPath -Value $hashLine -Encoding Ascii

    $exeSizeMb = [Math]::Round((Get-Item -LiteralPath $targetExe).Length / 1MB, 2)
    $zipSizeMb = [Math]::Round((Get-Item -LiteralPath $zipPath).Length / 1MB, 2)

    Write-Host ''
    Write-Host 'Nookim Windows x64 package ready:'
    Write-Host "  Stage Dir : $stageDir"
    Write-Host "  Binary    : $targetExe ($exeSizeMb MB)"
    Write-Host "  Archive   : $zipPath ($zipSizeMb MB)"
    Write-Host "  SHA256    : $shaPath"
    Write-Host "  Digest    : $($hashResult.Hash.ToLowerInvariant())"
}
finally {
    Pop-Location
}
