# Package the Windows host into a redistributable zip: dist/x86_64-windows/rd-host-windows-x86_64.zip
# Mirrors package-macos-app.sh / package-linux-deb.sh: the server URL and public-key pin are
# baked into the binaries at build time from server.yaml (RD_SERVER / RD_PIN).
# Requires the rustup target x86_64-pc-windows-msvc and VS 2022 Build Tools (C++ desktop).
$ErrorActionPreference = 'Stop'
$Root = Split-Path -Parent $PSScriptRoot
$ServerYaml = Join-Path $Root 'server.yaml'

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

Push-Location $Root
try {
    & cargo build --release --locked -p rd-host -p rd-host-ui
    if ($LASTEXITCODE -ne 0) { throw "cargo build failed with exit code $LASTEXITCODE" }
} finally {
    Pop-Location
}

$Out = Join-Path $Root 'dist/x86_64-windows'
$Stage = Join-Path $Out '.stage'
New-Item -ItemType Directory -Force -Path $Stage | Out-Null
$Exes = @('rd-host.exe', 'rd-host-ui.exe', 'rd-spawn.exe')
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
  rd-host-ui.exe  Desktop GUI: tray, background run, autostart. Recommended entry point.
  rd-host.exe     Command-line host.
  rd-spawn.exe    Put a local terminal program into a host session.

Config lives in %APPDATA%\RustDev\ (host.toml, host.key), created on first run.
Run rd-host-ui.exe, open Settings, confirm the server URL and pin, save and restart.
Enter the 8-digit device code shown in the GUI into the mobile app to pair.

No installer wizard is bundled: extract this zip to any folder and run rd-host-ui.exe.
'@
[System.IO.File]::WriteAllText((Join-Path $Stage 'README.txt'), $readme, (New-Object System.Text.UTF8Encoding($false)))

$Zip = Join-Path $Out 'rd-host-windows-x86_64.zip'
if (Test-Path $Zip) { Remove-Item $Zip -Force }
Compress-Archive -Path (Join-Path $Stage '*') -DestinationPath $Zip -CompressionLevel Optimal

$sums = foreach ($f in (Get-ChildItem $Stage -File)) {
    $h = (Get-FileHash $f.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
    "$h  $($f.Name)"
}
[System.IO.File]::WriteAllText((Join-Path $Out 'SHA256SUMS'), ($sums -join "`n") + "`n", (New-Object System.Text.UTF8Encoding($false)))
Remove-Item $Stage -Recurse -Force
Write-Host "Package: $Zip"
