# Update the per-user RustDev Host install from a local release build.
# Stops rd-host-ui, backs up the old binaries, copies the five exes from target/release,
# verifies their SHA256, then launches the installed rd-host-ui.exe. Rolls back on failure.
# Usage (from anywhere):
#   powershell -ExecutionPolicy Bypass -File scripts/windows/update-local-host.ps1
#   powershell -ExecutionPolicy Bypass -File scripts/windows/update-local-host.ps1 -NoStart
param(
    [string]$SourceDir = (Join-Path (Split-Path -Parent (Split-Path -Parent $PSScriptRoot)) 'target\release'),
    [string]$InstallDir = (Join-Path $env:LOCALAPPDATA 'Programs\RustDev Host'),
    [string]$BackupRoot = (Join-Path (Split-Path -Parent (Split-Path -Parent $PSScriptRoot)) 'dist\x86_64-windows'),
    [switch]$NoStart,
    [switch]$NoStop
)
$ErrorActionPreference = 'Stop'
$ExeNames = @('rd-host.exe', 'rd-host-ui.exe', 'rd-host-tui.exe', 'rd-cli.exe', 'rd-spawn.exe')

foreach ($n in $ExeNames) {
    $p = Join-Path $SourceDir $n
    if (-not (Test-Path $p)) { throw "Missing build artifact: $p" }
}
if (-not (Test-Path $InstallDir)) { throw "Install directory not found: $InstallDir" }

function Get-Sha256([string]$Path) {
    (Get-FileHash -Path $Path -Algorithm SHA256).Hash.ToLowerInvariant()
}

if (-not $NoStop) {
    $procs = @(Get-Process -Name 'rd-host-ui' -ErrorAction SilentlyContinue)
    foreach ($p in $procs) {
        Stop-Process -Id $p.Id -Force -ErrorAction Stop
        Write-Host "Stopped rd-host-ui pid=$($p.Id)"
    }
    if ($procs.Count -gt 0) {
        foreach ($p in $procs) {
            try { Wait-Process -Id $p.Id -Timeout 10 -ErrorAction Stop } catch {}
        }
        Start-Sleep -Milliseconds 500
    }
}

$stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
$backup = Join-Path $BackupRoot ("host-backup-" + $stamp)
New-Item -ItemType Directory -Force -Path $backup | Out-Null

$copied = @()
try {
    foreach ($n in $ExeNames) {
        $src = Join-Path $SourceDir $n
        $dst = Join-Path $InstallDir $n
        if (Test-Path $dst) {
            Copy-Item $dst (Join-Path $backup $n) -Force
        }
        $ok = $false
        for ($i = 0; $i -lt 5 -and -not $ok; $i++) {
            try {
                Copy-Item $src $dst -Force -ErrorAction Stop
                $ok = $true
            } catch {
                if ($i -eq 4) { throw "Copy failed for $n (is the file still in use?): $($_.Exception.Message)" }
                Start-Sleep -Seconds 1
            }
        }
        $hSrc = Get-Sha256 $src
        $hDst = Get-Sha256 $dst
        if ($hSrc -ne $hDst) { throw "Hash mismatch after copying $n (src=$hSrc dst=$hDst)" }
        $copied += $n
        Write-Host "Copied $n ($hSrc)"
    }
} catch {
    $err = $_
    Write-Warning ("Update failed: " + $err.Exception.Message + " -- restoring backup from " + $backup)
    foreach ($n in $copied) {
        $b = Join-Path $backup $n
        if (Test-Path $b) { Copy-Item $b (Join-Path $InstallDir $n) -Force }
    }
    throw $err
}

if ($NoStart) {
    Write-Host "Updated to: $InstallDir (not started, -NoStart); backup: $backup"
    exit 0
}

$exe = Join-Path $InstallDir 'rd-host-ui.exe'
$np = Start-Process -FilePath $exe -WorkingDirectory $InstallDir -PassThru
Start-Sleep -Seconds 5
$alive = Get-Process -Id $np.Id -ErrorAction SilentlyContinue
if (-not $alive) {
    Write-Warning "New rd-host-ui exited; rolling back from $backup"
    foreach ($n in $ExeNames) {
        $b = Join-Path $backup $n
        if (Test-Path $b) { Copy-Item $b (Join-Path $InstallDir $n) -Force }
    }
    $old = Start-Process -FilePath $exe -WorkingDirectory $InstallDir -PassThru
    throw "New rd-host-ui exited; restored previous binaries and relaunched pid=$($old.Id)"
}
Write-Host "Running pid=$($np.Id) path=$($alive.Path) backup=$backup"
