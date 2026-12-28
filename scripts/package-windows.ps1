# Package the Windows host into a redistributable zip: dist/x86_64-windows/rd-host-windows-x86_64.zip
# Mirrors package-macos-app.sh / package-linux-deb.sh: the server URL and public-key pin are
# baked into the binaries at build time from server.yaml (RD_SERVER / RD_PIN).
# Requires the rustup target x86_64-pc-windows-msvc and VS 2022 Build Tools (C++ desktop).
# -Installer additionally builds an Inno Setup setup.exe (requires Inno Setup 6 installed).
param([switch]$StaticCrt, [switch]$Installer)
$ErrorActionPreference = 'Stop'
$Root = Split-Path -Parent $PSScriptRoot
$ServerYaml = Join-Path $Root 'server.yaml'

# Resolve Inno Setup up front so -Installer fails fast before any build/packaging.
$iscc = $null
if ($Installer) {
    foreach ($p in @(
        'C:\Program Files (x86)\Inno Setup 6\ISCC.exe',
        'C:\Program Files\Inno Setup 6\ISCC.exe',
        (Join-Path $env:LOCALAPPDATA 'Programs\Inno Setup 6\ISCC.exe')
    )) {
        if (Test-Path $p) { $iscc = $p; break }
    }
    if (-not $iscc) { $cmd = Get-Command ISCC.exe -ErrorAction SilentlyContinue; if ($cmd) { $iscc = $cmd.Source } }
    if (-not $iscc) { throw '-Installer requires Inno Setup 6 (ISCC.exe) installed' }
}

function Get-CfgValue([string]$Key) {
    if (-not (Test-Path $ServerYaml)) { return '' }
    $m = Select-String -Path $ServerYaml -Pattern ("^\s+" + [regex]::Escape($Key) + ":\s*(.*)$") | Select-Object -First 1
    if (-not $m) { return '' }
    $v = $m.Matches[0].Groups[1].Value.Trim()
    # Match scripts/lib/cfg.sh: a leading quote takes everything up to the next
    # matching quote (an inline comment may follow); otherwise strip the comment.
    $quote = if ($v.Length -ge 1) { $v.Substring(0, 1) } else { '' }
    if ($quote -eq '"' -or $quote -eq "'") {
        $rest = $v.Substring(1)
        $end = $rest.IndexOf($quote)
        $v = if ($end -ge 0) { $rest.Substring(0, $end) } else { $rest }
    } else {
        $v = ($v -replace '\s+#.*$', '').Trim()
    }
    return $v
}

$Domain = Get-CfgValue 'domain'
$Pin = Get-CfgValue 'pin'
if ([string]::IsNullOrWhiteSpace($env:RD_SERVER)) {
    if ([string]::IsNullOrWhiteSpace($Domain)) { throw 'Set RD_SERVER or server.domain in server.yaml' }
    $env:RD_SERVER = "wss://$Domain/rustdev/ws"
}
if ([string]::IsNullOrWhiteSpace($env:RD_PIN)) { $env:RD_PIN = $Pin }
if ($env:RD_PIN -notmatch '^[0-9a-fA-F]{64}$') { throw 'Set RD_PIN or server.pin (64 hex chars) in server.yaml' }

if ([string]::IsNullOrWhiteSpace($env:RD_UPDATE_KEY)) { $env:RD_UPDATE_KEY = Get-CfgValue 'update_key' }

Push-Location $Root
try {
    if ($StaticCrt) { $env:RUSTFLAGS = '-C target-feature=+crt-static' }
    & cargo build --release --locked -p rd-host -p rd-host-ui -p rd-host-tui -p rd-cli
    if ($LASTEXITCODE -ne 0) { throw "cargo build failed with exit code $LASTEXITCODE" }
} finally {
    Pop-Location
}

$Out = Join-Path $Root 'dist/x86_64-windows'
$Stage = Join-Path $Out '.stage'
# Start from a clean stage so a previous failed run cannot leak stale files into the package.
if (Test-Path $Stage) { Remove-Item $Stage -Recurse -Force }
New-Item -ItemType Directory -Force -Path $Stage | Out-Null
$Exes = @('rd-host.exe', 'rd-host-ui.exe', 'rd-host-tui.exe', 'rd-cli.exe', 'rd-spawn.exe')
foreach ($e in $Exes) {
    $src = Join-Path $Root ("target/release/" + $e)
    if (-not (Test-Path $src)) { throw "Missing build artifact: $src" }
    Copy-Item $src (Join-Path $Stage $e) -Force
}

$readme = @'
RustDev Windows Host
====================
Build-time defaults for the server URL and public-key pin are baked into rd-host-ui.exe.

Files:
  rd-host-ui.exe  Desktop GUI: tray, background run, autostart, preview, quota. Recommended entry point.
  rd-host.exe     Command-line host daemon (also supports run/attach/attach/external).
  rd-host-tui.exe Console UI for Windows Terminal / cmd.
  rd-cli.exe      Protocol test client.
  rd-spawn.exe    Put a local terminal program into a host session.
  install.ps1     Per-user installer / uninstaller (no administrator rights required).

Install (recommended, easiest):
  Run RustDev-Host-setup.exe (if present) - a guided installer, no admin rights needed.
Or use the script installer:
  powershell -ExecutionPolicy Bypass -File install.ps1
  powershell -ExecutionPolicy Bypass -File install.ps1 -AddToPath
  powershell -ExecutionPolicy Bypass -File install.ps1 -Uninstall
Or extract and run rd-host-ui.exe directly.

Config lives in %APPDATA%\RustDev\ (host.toml, host.key), created on first run.
Run rd-host-ui.exe, open Settings, confirm the server URL and pin, save and restart.
Enter the 8-digit device code shown in the GUI into the mobile app to pair.
WebView2 Runtime is required for Markdown/HTML preview; install.ps1 checks and warns if missing.
The binaries are not Authenticode-signed yet; SmartScreen may warn on first run.
'@
[System.IO.File]::WriteAllText((Join-Path $Stage 'README.txt'), $readme, (New-Object System.Text.UTF8Encoding($false)))
Copy-Item (Join-Path $Root 'scripts/windows/install.ps1') (Join-Path $Stage 'install.ps1') -Force

foreach ($notice in @('LICENSE-APACHE', 'THIRD-PARTY-NOTICES.md')) {
    Copy-Item (Join-Path $Root $notice) (Join-Path $Stage $notice) -Force
}

$Zip = Join-Path $Out 'rd-host-windows-x86_64.zip'
if (Test-Path $Zip) { Remove-Item $Zip -Force }
Compress-Archive -Path (Join-Path $Stage '*') -DestinationPath $Zip -CompressionLevel Optimal

# Inno Setup: build a guided setup.exe from the same staged files.
$setupExe = $null
if ($Installer) {
    $iss = Join-Path $Root 'scripts/windows/installer.iss'
    $verLine = Select-String -Path (Join-Path $Root 'Cargo.toml') -Pattern '^version\s*=\s*"([^"]+)"' | Select-Object -First 1
    if (-not $verLine) { throw 'Cannot read the workspace version from Cargo.toml' }
    $appVersion = $verLine.Matches[0].Groups[1].Value
    & $iscc ("/DStageDir=$Stage") ("/DMyAppVersion=$appVersion") $iss
    if ($LASTEXITCODE -ne 0) { throw "ISCC.exe failed with exit code $LASTEXITCODE" }
    $setupExe = Join-Path $Stage 'RustDev-Host-setup.exe'
    if (-not (Test-Path $setupExe)) { throw "Inno Setup did not produce $setupExe" }
    Copy-Item $setupExe (Join-Path $Out 'RustDev-Host-setup.exe') -Force
    $setupExe = Join-Path $Out 'RustDev-Host-setup.exe'
}

# SHA256SUMS covers the files inside the zip (verifiable after extraction), plus setup.exe if built.
$sums = foreach ($f in (Get-ChildItem $Stage -File | Where-Object { $_.Name -ne 'RustDev-Host-setup.exe' })) {
    $h = (Get-FileHash $f.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
    "$h  $($f.Name)"
}
if ($setupExe) {
    $h = (Get-FileHash $setupExe -Algorithm SHA256).Hash.ToLowerInvariant()
    $sums += "$h  RustDev-Host-setup.exe"
}
[System.IO.File]::WriteAllText((Join-Path $Out 'SHA256SUMS'), ($sums -join "`n") + "`n", (New-Object System.Text.UTF8Encoding($false)))
Remove-Item $Stage -Recurse -Force
Write-Host "Package: $Zip"
if ($setupExe) { Write-Host "Installer: $setupExe" }
