; Manga Viewer Inno Setup Installer Script (x64)
; ビルド例:
;   ISCC.exe /DAppVersion=2.5.2 /DAppTag=v2.5.2 /DStageDir=..\dist\manga-viewer-v2.5.2-windows-x64 /DOutputDir=..\dist manga-viewer.iss

#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif

#ifndef AppTag
  #define AppTag "dev"
#endif

#ifndef StageDir
  #define StageDir "..\dist\manga-viewer-" + AppTag + "-windows-x64"
#endif

#ifndef OutputDir
  #define OutputDir "..\dist"
#endif

#define AppName "Manga Viewer"
#define AppPublisher "Kuromaro"
#define AppURL "https://github.com/Kuromaro/manga-viewer"
#define AppExeName "manga-viewer.exe"
#define AppMutexName "Local\MangaViewerGpuiSingleInstance"

[Setup]
; 既存バージョンの上書きアップグレード識別用 GUID（変更しないこと）
AppId={{8E5F2D61-9A3B-4C7E-B1D4-2F6A8C0E9D31}
AppName={#AppName}
AppVersion={#AppVersion}
AppVerName={#AppName} {#AppVersion}
AppPublisher={#AppPublisher}
AppPublisherURL={#AppURL}
AppSupportURL={#AppURL}
AppUpdatesURL={#AppURL}

; ユーザー単位 (%LOCALAPPDATA%\Programs) と全ユーザー (Program Files) の両対応
DefaultDirName={autopf}\{#AppName}
DefaultGroupName={#AppName}
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
DisableProgramGroupPage=yes

; 64-bit Windows 向け
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible

; 出力設定
OutputDir={#OutputDir}
OutputBaseFilename=manga-viewer-{#AppTag}-windows-x64-setup
SetupIconFile=..\crates\manga-viewer\icons\icon.ico
UninstallDisplayIcon={app}\{#AppExeName}
UninstallDisplayName={#AppName}

; 圧縮設定
Compression=lzma2/max
SolidCompression=yes

; UI / 動作設定
WizardStyle=modern
ShowLanguageDialog=auto
CloseApplications=yes
AppMutex={#AppMutexName}
LicenseFile={#StageDir}\LICENSE-MIT

[Languages]
Name: "japanese"; MessagesFile: "compiler:Languages\Japanese.isl"
Name: "english"; MessagesFile: "compiler:Default.isl"

[LangOptions]
; 非日本語システムロケールや Windows サンドボックスでの豆腐 (□) 対策として日本語フォントを明示指定
japanese.DialogFontName=Yu Gothic UI
japanese.DialogFontSize=9
japanese.WelcomeFontName=Yu Gothic UI
japanese.TitleFontName=Yu Gothic UI

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[InstallDelete]
; v2.19.0 以前で同梱していた旧アップデーター実行ファイルを上書き時に削除する
Type: files; Name: "{app}\manga-updater.exe"

[Files]
Source: "{#StageDir}\{#AppExeName}"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\.installed"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\README.en.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\CHANGELOG.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\LICENSE-MIT"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\LICENSE-APACHE"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\{#AppName}"; Filename: "{app}\{#AppExeName}"
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\{#AppExeName}"; Tasks: desktopicon

[Run]
Filename: "{app}\{#AppExeName}"; Description: "{cm:LaunchProgram,{#StringChange(AppName, '&', '&&')}}"; Flags: nowait postinstall skipifsilent
