# Per-user installer for RustDev Host on Windows (no administrator rights required).
# Usage:
#   powershell -ExecutionPolicy Bypass -File install.ps1
#   powershell -ExecutionPolicy Bypass -File install.ps1 -AddToPath
#   powershell -ExecutionPolicy Bypass -File install.ps1 -Uninstall
param(
    [string]$InstallDir = (Join-Path $env:LOCALAPPDATA 'Programs\RustDev Host'),
    [switch]$AddToPath,
    [switch]$Uninstall
)
$ErrorActionPreference = 'Stop'
$Here = Split-Path -Parent $MyInvocation.MyCommand.Path
$ExeNames = @('rd-host.exe', 'rd-host-ui.exe', 'rd-host-tui.exe', 'rd-cli.exe', 'rd-spawn.exe')

function Get-ShortcutPaths {
    $desktop = [Environment]::GetFolderPath('Desktop')
    $startMenu = Join-Path ([Environment]::GetFolderPath('Programs')) 'RustDev Host'
    return @(
        (Join-Path $desktop 'RustDev Host.lnk'),
        (Join-Path $startMenu 'RustDev Host.lnk')
    )
}

function Remove-UserPathEntry([string]$Dir) {
    $key = 'HKCU:\Environment'
    try {
        $cur = (Get-ItemProperty -Path $key -Name Path -ErrorAction Stop).Path
    } catch { return }
    $parts = $cur -split ';' | Where-Object { $_ -and ($_.TrimEnd('\') -ne $Dir.TrimEnd('\')) }
    Set-ItemProperty -Path $key -Name Path -Value ($parts -join ';')
}

if ($Uninstall) {
    foreach ($lnk in Get-ShortcutPaths) { if (Test-Path $lnk) { Remove-Item $lnk -Force } }
    Remove-UserPathEntry $InstallDir
    if (Test-Path $InstallDir) { Remove-Item $InstallDir -Recurse -Force }
    Write-Host 'RustDev Host 已卸载；用户数据保留在 %APPDATA%\RustDev。'
    exit 0
}

New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
foreach ($exe in $ExeNames) {
    $src = Join-Path $Here $exe
    if (-not (Test-Path $src)) { throw "缺少程序文件：$src" }
    Copy-Item $src (Join-Path $InstallDir $exe) -Force
}
Copy-Item (Join-Path $Here 'README.txt') (Join-Path $InstallDir 'README.txt') -Force -ErrorAction SilentlyContinue
Copy-Item $MyInvocation.MyCommand.Path (Join-Path $InstallDir 'uninstall.ps1') -Force

$shell = New-Object -ComObject WScript.Shell
foreach ($lnk in Get-ShortcutPaths) {
    $parent = Split-Path -Parent $lnk
    New-Item -ItemType Directory -Force -Path $parent | Out-Null
    $sc = $shell.CreateShortcut($lnk)
    $sc.TargetPath = Join-Path $InstallDir 'rd-host-ui.exe'
    $sc.WorkingDirectory = $InstallDir
    $sc.IconLocation = Join-Path $InstallDir 'rd-host-ui.exe'
    $sc.Description = 'RustDev Host'
    $sc.Save()
}

if ($AddToPath) {
    $key = 'HKCU:\Environment'
    try { $cur = (Get-ItemProperty -Path $key -Name Path -ErrorAction Stop).Path } catch { $cur = '' }
    $parts = @($cur -split ';' | Where-Object { $_ })
    if (-not ($parts | Where-Object { $_.TrimEnd('\') -eq $InstallDir.TrimEnd('\') })) {
        Set-ItemProperty -Path $key -Name Path -Value (($parts + $InstallDir) -join ';')
        Write-Host '已把安装目录加入当前用户的 PATH（重新打开终端后生效）；如未生效请重新登录。' 
    }
}

# Check WebView2 Runtime (Evergreen) presence; report only, never download silently.
$wv2Guids = @('{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}')
$wv2Found = $false
foreach ($p in @(
    'HKLM:\SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients',
    'HKLM:\SOFTWARE\Microsoft\EdgeUpdate\Clients',
    'HKCU:\SOFTWARE\Microsoft\EdgeUpdate\Clients'
)) {
    foreach ($g in $wv2Guids) {
        $client = Join-Path $p $g
        try {
            $pv = (Get-ItemProperty -Path $client -Name pv -ErrorAction Stop).pv
            if ($pv -and $pv -ne '0.0.0.0') { $wv2Found = $true }
        } catch {}
    }
}
if (-not $wv2Found) {
    Write-Warning '未检测到 WebView2 Runtime：Markdown/HTML 预览需要它。请从 https://developer.microsoft.com/microsoft-edge/webview2/ 安装 Evergreen Runtime 后重试。'
} else {
    Write-Host 'WebView2 Runtime 已安装。'
}

Write-Host "已安装到：$InstallDir"
Write-Host '双击桌面/开始菜单的 RustDev Host 启动；配置与密钥保存在 %APPDATA%\RustDev。'
Write-Host '卸载：powershell -ExecutionPolicy Bypass -File install.ps1 -Uninstall'
Write-Host '注意：未签名的程序首次运行可能触发 SmartScreen 提示；确认来源后再放行。'
