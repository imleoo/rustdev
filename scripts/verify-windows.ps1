# Windows 宿主机真机验收脚本：校验产物、依赖、注册表与命令行冒烟；GUI/托盘/预览需在已登录交互桌面人工确认。
# 用法：powershell -ExecutionPolicy Bypass -File scripts\verify-windows.ps1 [-DistDir PATH] [-SkipTests] [-InstallTest]
param(
    [string]$DistDir = (Join-Path (Split-Path -Parent $PSScriptRoot) 'dist\x86_64-windows'),
    [switch]$SkipTests,
    [switch]$InstallTest
)
$ErrorActionPreference = 'Continue'
$Root = Split-Path -Parent $PSScriptRoot
$Fail = 0
function Pass([string]$m) { Write-Host "[PASS] $m" }
function Fail([string]$m) { Write-Host "[FAIL] $m"; $script:Fail++ }
function Skip([string]$m) { Write-Host "[SKIP] $m" }
function Info([string]$m) { Write-Host "[INFO] $m" }

Write-Host "== Windows 真机验收 =="
$os = Get-CimInstance Win32_OperatingSystem
Info ("os: " + $os.Caption + " " + $os.Version + "  arch: " + $env:PROCESSOR_ARCHITECTURE)
Info ("interactive: " + [Environment]::UserInteractive + "  user: " + $env:USERNAME)

Write-Host "== 1. 产物与校验和 =="
if (Test-Path (Join-Path $DistDir 'SHA256SUMS')) {
    $bad = @()
    foreach ($line in Get-Content (Join-Path $DistDir 'SHA256SUMS')) {
        if ($line -match '^([0-9a-fA-F]{64})\s+(.+)$') {
            $want = $Matches[1].ToLowerInvariant(); $name = $Matches[2].Trim()
            $path = Join-Path $DistDir $name
            if (-not (Test-Path $path)) { $bad += "$name (missing)"; continue }
            $got = (Get-FileHash -Path $path -Algorithm SHA256).Hash.ToLowerInvariant()
            if ($got -ne $want) { $bad += "$name (hash mismatch)" }
        }
    }
    if ($bad.Count -eq 0) { Pass 'SHA256SUMS 校验通过' } else { Fail ('SHA256SUMS 校验失败: ' + ($bad -join ', ')) }
} else { Fail "缺少 $DistDir\SHA256SUMS" }
foreach ($e in @('rd-host.exe','rd-host-ui.exe','rd-host-tui.exe','rd-cli.exe','rd-spawn.exe','install.ps1')) {
    if (Test-Path (Join-Path $DistDir $e)) { Pass "产物存在：$e" } else { Fail "缺少产物：$e" }
}

Write-Host "== 2. 运行时依赖 =="
if (Get-Command git -ErrorAction SilentlyContinue) { Pass 'git 在 PATH 中' } else { Fail 'git 不在 PATH 中' }
$wv2 = $false
foreach ($p in @('HKLM:\SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}',
                 'HKLM:\SOFTWARE\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}',
                 'HKCU:\SOFTWARE\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}')) {
    try { $pv = (Get-ItemProperty -Path $p -Name pv -ErrorAction Stop).pv; if ($pv -and $pv -ne '0.0.0.0') { $wv2 = $true } } catch {}
}
if ($wv2) { Pass 'WebView2 Runtime 已安装' } else { Fail '未检测到 WebView2 Runtime（预览需要，请安装 Evergreen Runtime）' }

Write-Host "== 3. 命令行冒烟 =="
$tui = Join-Path $DistDir 'rd-host-tui.exe'
if (Test-Path $tui) {
    $out = & $tui --help 2>&1 | Out-String
    if ($LASTEXITCODE -eq 0 -and $out -match 'usage: rd-host-tui') { Pass 'rd-host-tui --help 正常' } else { Fail ("rd-host-tui --help 异常: " + $out.Trim()) }
}
$hostExe = Join-Path $DistDir 'rd-host.exe'
if (Test-Path $hostExe) {
    $out = & $hostExe --definitely-unknown 2>&1 | Out-String
    if ($out -match 'unknown argument') { Pass 'rd-host 参数解析响应正常' } else { Fail ("rd-host 未按预期报参数错误: " + $out.Trim()) }
}

if (-not $SkipTests) {
    if (Get-Command cargo -ErrorAction SilentlyContinue) {
        Push-Location $Root
        try {
            # 与 .github/workflows/windows.yml 一致；一条命令里写两个 --lib 会被 cargo 直接拒绝
            & cargo test -p rd-host -p rd-host-ui
            $a = $LASTEXITCODE
            & cargo test -p rd-workbench --lib
            $b = $LASTEXITCODE
            & cargo test -p rd-host-tui
            $c = $LASTEXITCODE
            if ($a -eq 0 -and $b -eq 0 -and $c -eq 0) { Pass 'cargo 测试通过' } else { Fail "cargo 测试失败 (exit $a / $b / $c)" }
        } finally { Pop-Location }
    } else { Skip '未安装 cargo，跳过源码测试' }
} else { Skip '源码测试（默认运行，-SkipTests 跳过）' }

if ($InstallTest) {
    Write-Host "== 4. 安装/卸载测试 =="
    $tmpDir = Join-Path $env:TEMP ("rd-install-test-" + [guid]::NewGuid().ToString('N'))
    try {
        & (Join-Path $DistDir 'install.ps1') -InstallDir $tmpDir
        foreach ($e in @('rd-host.exe','rd-host-ui.exe','rd-host-tui.exe','rd-cli.exe','rd-spawn.exe')) {
            if (Test-Path (Join-Path $tmpDir $e)) { Pass "安装后存在：$e" } else { Fail "安装后缺少：$e" }
        }
        & (Join-Path $DistDir 'install.ps1') -InstallDir $tmpDir -Uninstall
        if (-not (Test-Path $tmpDir)) { Pass '卸载已移除程序目录' } else { Fail '卸载后程序目录仍存在' }
        if (Test-Path (Join-Path $env:APPDATA 'RustDev')) { Pass '卸载保留了用户数据（%APPDATA%\RustDev）' } else { Info '用户数据目录不存在（尚未运行过，可接受）' }
    } catch { Fail ("安装/卸载测试异常: " + $_.Exception.Message) }
} else { Skip '安装/卸载测试（加 -InstallTest 运行）' }

Write-Host "== 5. 交互桌面人工验收清单 =="
Write-Host @'
[MANUAL] 在已登录的交互桌面（RDP/本机控制台，不能是纯服务会话）中：
  - 运行 install.ps1 安装并启动 rd-host-ui：SmartScreen 提示、托盘图标、菜单状态文本
  - 主题跟随系统/浅色/深色切换，中文字体（微软雅黑）无方块
  - 打开 Markdown/HTML 预览正常；卸载或隐藏 WebView2 时显示可读错误提示
  - 外部 AI 进程列表：claude/codex/codebuddy/agy 被识别，宿主机会话不出现，接管流程可用
  - agy 状态栏桥接启用/关闭后 settings.json 变更与还原
  - rd-host run/attach/ls 经命名管道可用，Ctrl-] d 分离；powershell/cmd 多层子进程结束清空整棵树
  - 开机自启、关窗后台运行、单实例唤醒；与无界面 rd-host 服务并存时的提示
  - TUI 在 Windows Terminal 中中文显示、按键、鼠标、缩放
'@
if ($Fail -gt 0) { Write-Host "RESULT: FAIL ($Fail 项失败)"; exit 1 }
Write-Host 'RESULT: PASS（人工项仍需按上面清单确认并保存截图）'
