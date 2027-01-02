; SimplePlayer Inno Setup Installer Script
; Build: iscc installer\SimplePlayer.iss (after running scripts\build-release.ps1)

#define MyAppName "SimplePlayer"
#ifndef MyAppVersion
  #define MyAppVersion "0.4.5"
#endif
#define MyAppPublisher "SimplePlayer"
#define MyAppExeName "simpleplayer.exe"

[Setup]
AppId={{8E74A2C4-3B19-4C89-9D21-5F7E6A9B1042}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
AppPublisher={#MyAppPublisher}
DefaultDirName={localappdata}\Programs\{#MyAppName}
DefaultGroupName={#MyAppName}
AllowNoIcons=yes
OutputDir=..\dist\installer
OutputBaseFilename=SimplePlayer-Setup-{#MyAppVersion}
SetupIconFile=..\assets\app.ico
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
PrivilegesRequired=lowest
UninstallDisplayIcon={app}\{#MyAppExeName}

[Languages]
Name: "japanese"; MessagesFile: "compiler:Languages\Japanese.isl"
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "registerassoc"; Description: "Windows の「既定のアプリ」候補へ登録する (動画・音声・画像)"; Flags: checkedonce
Name: "desktopicon"; Description: "デスクトップにショートカットを作成する"; Flags: unchecked

[Files]
Source: "..\dist\portable\simpleplayer.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\dist\portable\libmpv-2.dll"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\dist\portable\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\dist\portable\THIRD_PARTY_LICENSES.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\dist\portable\licenses\*"; DestDir: "{app}\licenses"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{group}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"
Name: "{group}\{#MyAppName} をアンインストール"; Filename: "{uninstallexe}"
Name: "{autodesktop}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; Tasks: desktopicon

[Run]
Filename: "{app}\{#MyAppExeName}"; Parameters: "--register --silent"; Tasks: registerassoc; Flags: runhidden waituntilterminated
Filename: "{app}\{#MyAppExeName}"; Description: "{#MyAppName} を起動する"; Flags: nowait postinstall skipifsilent unchecked

[UninstallRun]
Filename: "{app}\{#MyAppExeName}"; Parameters: "--unregister --silent"; Flags: runhidden waituntilterminated; RunOnceId: "UnregisterSimplePlayer"
