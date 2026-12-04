; Melody Alpha —— Windows 安装包（Inno Setup 6）
;
; 用法（在仓库根目录执行）：
;   iscc /DMyAppVersion=0.1.0 packaging\windows\melody-alpha.iss
; 也可以不传 /D，改用环境变量 MELODY_ALPHA_VERSION，效果相同。
;
; 约定：
;   - 输入是本仓库 scripts/package-windows.ps1 产出的便携目录
;     target\bundle\melody-alpha-windows-x86_64（melody-app.exe + assets + README）；
;   - 输出固定写到 target\bundle\melody-alpha-<版本>-windows-x86_64-setup.exe；
;   - 默认按当前用户安装（PrivilegesRequired=lowest 时 {autopf} 解析为
;     %LOCALAPPDATA%\Programs\Melody Alpha），不弹 UAC；安装向导里也可以显式
;     选择「为所有用户安装」（PrivilegesRequiredOverridesAllowed=dialog），
;     那种情况才需要管理员权限；
;   - 卸载只清安装目录、快捷方式与注册表项，**不删**用户配置
;     （%APPDATA%\Melody\melody-alpha 由程序自己管理）。
;
; 编码：本文件必须保存为 UTF-8 with BOM。Inno Setup 6 只有看到 BOM 才按 UTF-8
; 读取，否则按系统 ANSI 代码页解析，中文注释会变乱码。

; ---------------------------------------------------------------------------
; 版本号：CI 传 /DMyAppVersion=<version>，或设置环境变量 MELODY_ALPHA_VERSION。
; ---------------------------------------------------------------------------
#ifndef MyAppVersion
  #define MyAppVersion GetEnv("MELODY_ALPHA_VERSION")
#endif
#if MyAppVersion == ""
  #define MyAppVersion "0.0.0-dev"
#endif

; 安装包的输入目录（相对本文件所在的 packaging\windows）。CI 里可用
; /DWindowsBundleDir=... 覆盖，本地调试换目录时不必改脚本。
#ifndef WindowsBundleDir
  #define WindowsBundleDir "..\..\target\bundle\melody-alpha-windows-x86_64"
#endif

; 输出目录（相对本文件）。固定是 target\bundle，和 zip 包并排。
#ifndef WindowsOutputDir
  #define WindowsOutputDir "..\..\target\bundle"
#endif

#define MyAppName "Melody Alpha"
#define MyAppPublisher "Melody Alpha"
#define MyAppExeName "melody-app.exe"
; AppId 一经发布就不能再改：Inno 靠它识别「同一个产品的升级 / 卸载」。
; Inno 里只有 "{{" 是转义（表示一个字面 "{"），结尾用单个 "}" 即可。
#define MyAppId "{{9F0F4C71-3D0B-4E4B-9C1E-5A2B7C8D4E60}"

[Setup]
AppId={#MyAppId}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
AppPublisher={#MyAppPublisher}
AppPublisherURL=https://github.com/Lhy723/melody-alpha
AppSupportURL=https://github.com/Lhy723/melody-alpha/issues
; 文件版本资源只接受纯数字。预发布版本（如 0.2.0-rc.1）带 "-"，会被 Inno
; 拒绝，所以只在正式版本里写入 VersionInfoVersion。
#if Pos("-", MyAppVersion) == 0
VersionInfoVersion={#MyAppVersion}
#endif
; 程序用到 d3d11 / dcomp / DirectWrite，最低 Windows 10；低于此版本直接拒绝安装，
; 而不是装完再崩在启动阶段。
MinVersion=10.0
; melody-app.exe 只出 x86_64（CI 构建是 x86_64-pc-windows-msvc），32 位系统直接拒绝。
; x64compatible 需要 Inno Setup 6.3+；更老的编译器请改成 x64。
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
DefaultDirName={autopf}\Melody Alpha
DefaultGroupName={#MyAppName}
DisableProgramGroupPage=yes
; 默认「仅为我安装」，不需要管理员权限；向导里仍可切换为所有用户安装。
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
OutputDir={#WindowsOutputDir}
OutputBaseFilename=melody-alpha-{#MyAppVersion}-windows-x86_64-setup
SetupIconFile=..\..\assets\icons\app-icon.ico
UninstallDisplayIcon={app}\app-icon.ico
UninstallDisplayName={#MyAppName}
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
; 安装/卸载前关掉正在运行的 Melody Alpha，避免文件占用导致更新失败。
CloseApplications=yes
RestartApplications=no

[Languages]
#ifdef ChineseUI
; CI 检测到 Inno 自带的简体中文语言文件时才会加上 /DChineseUI。
Name: "chs"; MessagesFile: "compiler:Languages\ChineseSimplified.isl"
#else
Name: "en"; MessagesFile: "compiler:Default.isl"
#endif

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
; 便携目录里的三个文件原样装进 {app}；缺任何一个 ISCC 会直接失败（fail closed）。
Source: "{#WindowsBundleDir}\{#MyAppExeName}"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#WindowsBundleDir}\assets\mock-appcast.json"; DestDir: "{app}\assets"; Flags: ignoreversion
Source: "{#WindowsBundleDir}\README-WINDOWS.txt"; DestDir: "{app}"; Flags: ignoreversion
; 应用图标随包安装：开始菜单快捷方式与「应用和功能」里的卸载项都用它。
Source: "..\..\assets\icons\app-icon.ico"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; IconFilename: "{app}\app-icon.ico"
Name: "{autodesktop}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; IconFilename: "{app}\app-icon.ico"; Tasks: desktopicon

[Run]
Filename: "{app}\{#MyAppExeName}"; Description: "{cm:LaunchProgram,{#MyAppName}}"; Flags: nowait postinstall skipifsilent

[Registry]
; App Paths：让「运行」对话框与其它程序能直接按名字找到 melody-app.exe。
; HKA 会跟随安装范围（HKCU 或 HKLM）；uninsdeletekey 保证卸载时删干净。
Root: HKA; Subkey: "Software\Microsoft\Windows\CurrentVersion\App Paths\{#MyAppExeName}"; ValueType: string; ValueName: ""; ValueData: "{app}\{#MyAppExeName}"; Flags: uninsdeletekey

; 不写 [UninstallDelete]：安装目录与快捷方式由 Inno 自动回收，
; 而 %APPDATA%\Melody\melody-alpha 下的用户配置故意保留，重装后继续生效。
