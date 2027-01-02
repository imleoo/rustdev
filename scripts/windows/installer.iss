; Inno Setup 6 脚本：RustDev Host 每用户安装包（无需管理员权限）
; 由 scripts/package-windows.ps1 -Installer 调用，源文件来自 dist/x86_64-windows/.stage
; 手动构建：在装有 Inno Setup 的机器上运行
;   ISCC.exe /DStageDir=dist\x86_64-windows\.stage scripts\windows\installer.iss

#define MyAppName "RustDev Host"
; 版本号由 package-windows.ps1 按 Cargo.toml 传入（/DMyAppVersion=…）；单独运行时用下面的缺省值
#ifndef MyAppVersion
#define MyAppVersion "0.4.24"
#endif
#define MyAppPublisher "RustDev"
#define MyAppExeName "rd-host-ui.exe"
#define MyAppId "{{ECEEFC61-6E6E-423F-A5C7-258E4044D106}}"

#ifndef StageDir
  #define StageDir "..\..\dist\x86_64-windows\.stage"
#endif

[Setup]
AppId={#MyAppId}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
AppVerName={#MyAppName} {#MyAppVersion}
AppPublisher={#MyAppPublisher}
DefaultDirName={localappdata}\Programs\{#MyAppName}
DefaultGroupName={#MyAppName}
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=commandline
OutputDir={#StageDir}
OutputBaseFilename=RustDev-Host-setup
SetupIconFile=app-icon.ico
UninstallDisplayIcon={app}\{#MyAppExeName}
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
DisableProgramGroupPage=yes
; 用户数据与密钥在 %APPDATA%\RustDev，不在安装目录，卸载时天然保留
UninstallFilesDir={app}

[Languages]
Name: "en"; MessagesFile: "compiler:Default.isl"
; 简体中文语言文件 ChineseSimplified.isl 不在 Inno Setup 官方安装包中，需自行放到
; Inno Setup 的 Languages 目录后取消下面这行的注释（CI 默认无此文件，故默认关闭）：
; Name: "zh"; MessagesFile: "compiler:Languages\ChineseSimplified.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked
Name: "addtopath"; Description: "Add install directory to PATH (current user)"; GroupDescription: "Other:"

[Files]
Source: "{#StageDir}\rd-host-ui.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\rd-host.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\rd-host-tui.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\rd-cli.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\rd-spawn.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\README.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\LICENSE-APACHE"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\THIRD-PARTY-NOTICES.md"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"
Name: "{autodesktop}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; Tasks: desktopicon

[Run]
Filename: "{app}\{#MyAppExeName}"; Description: "{cm:LaunchProgram,{#StringChange(MyAppName, '&', '&&')}}"; Flags: nowait postinstall skipifsilent
; 在线更新走静默安装并带 /RELAUNCH=1：装完把界面重新拉起来
Filename: "{app}\{#MyAppExeName}"; Flags: nowait; Check: RelaunchRequested

[Code]
function RelaunchRequested: Boolean;
begin
  Result := WizardSilent and (ExpandConstant('{param:RELAUNCH|0}') = '1');
end;

{ 检测 WebView2 Runtime（Evergreen），仅提示不阻断安装，与 install.ps1 行为一致 }
function WebView2Installed: Boolean;
var
  pv: String;
begin
  Result := False;
  if RegQueryStringValue(HKLM, 'SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}', 'pv', pv) then
    Result := (pv <> '') and (pv <> '0.0.0.0');
  if not Result then
    if RegQueryStringValue(HKLM, 'SOFTWARE\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}', 'pv', pv) then
      Result := (pv <> '') and (pv <> '0.0.0.0');
  if not Result then
    if RegQueryStringValue(HKCU, 'SOFTWARE\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}', 'pv', pv) then
      Result := (pv <> '') and (pv <> '0.0.0.0');
end;

{ 从分号分隔的 PATH 中移除等于 target 的项，避免重复添加 }
function RemovePathEntry(path, target: String): String;
var
  parts: TStringList;
  i: Integer;
  resultPath: String;
begin
  parts := TStringList.Create;
  try
    parts.StrictDelimiter := True;
    parts.Delimiter := ';';
    parts.DelimitedText := path;
    resultPath := '';
    for i := 0 to parts.Count - 1 do
    begin
      if parts.Strings[i] <> target then
      begin
        if resultPath <> '' then resultPath := resultPath + ';';
        resultPath := resultPath + parts.Strings[i];
      end;
    end;
    Result := resultPath;
  finally
    parts.Free;
  end;
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  oldPath, installDir: String;
begin
  { 安装结束后处理 PATH（当前用户），幂等：去掉旧的同路径项再加到末尾 }
  if (CurStep = ssPostInstall) and WizardIsTaskSelected('addtopath') then
  begin
    installDir := ExpandConstant('{app}');
    if RegQueryStringValue(HKCU, 'Environment', 'Path', oldPath) then
      oldPath := RemovePathEntry(oldPath, installDir)
    else
      oldPath := '';
    if oldPath <> '' then
      RegWriteStringValue(HKCU, 'Environment', 'Path', oldPath + ';' + installDir)
    else
      RegWriteStringValue(HKCU, 'Environment', 'Path', installDir);
  end;
end;

function InitializeSetup: Boolean;
begin
  Result := True;
  if not WebView2Installed then
    MsgBox('未检测到 WebView2 Runtime：Markdown/HTML 预览需要它。' + #13#10 +
      '可从 https://developer.microsoft.com/microsoft-edge/webview2/ 安装 Evergreen Runtime。' + #13#10 +
      '不影响本安装，稍后安装即可。', mbInformation, MB_OK);
end;
