; The Windows installer of ZapSpace, built by Inno Setup in the Windows workflow:
;
;   iscc /DAppVersion=0.1.0 /DSource=target\release packaging\windows\ZapSpace.iss
;
; It installs for the user alone (no administrator), under %LOCALAPPDATA%\Programs, and
; puts a Start menu shortcut that carries the identity the notifications come from
; (ASOFT.ZapSpace, as in desk.rs). The accounts live in %APPDATA%\ZapSpace and are
; left where they are when ZapSpace is uninstalled.

#ifndef AppVersion
  #define AppVersion "0.1.0"
#endif
#ifndef Source
  #define Source "..\..\target\release"
#endif

[Setup]
AppId={{6F0B1C2E-5A7D-4E3B-9C41-2D8A7E5F3B10}
AppName=ZapSpace
AppVersion={#AppVersion}
AppPublisher=ASOFT
DefaultDirName={autopf}\ZapSpace
DefaultGroupName=ZapSpace
DisableProgramGroupPage=yes
DisableDirPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir=..\..\target\installer
OutputBaseFilename=ZapSpace-{#AppVersion}-setup
SetupIconFile=ZapSpace.ico
UninstallDisplayIcon={app}\ZapSpace.ico
UninstallDisplayName=ZapSpace
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
; A copy that is running is asked to close before its files are replaced.
CloseApplications=yes
RestartApplications=no

[Languages]
Name: "pt"; MessagesFile: "compiler:Languages\BrazilianPortuguese.isl"
Name: "en"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
; The window and its camera helper: the command-line tool (zapspace.exe) is for development.
Source: "{#Source}\zapspace-ui.exe"; DestDir: "{app}"; DestName: "ZapSpace.exe"; Flags: ignoreversion
; The camera of video calls, beside the window, where sight.rs looks for it.
Source: "{#Source}\zapspace-webcam.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "ZapSpace.ico"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
; The name of this shortcut is what desk.rs looks for to know it may use the identity.
Name: "{userprograms}\ZapSpace"; Filename: "{app}\ZapSpace.exe"; IconFilename: "{app}\ZapSpace.ico"; AppUserModelID: "ASOFT.ZapSpace"
Name: "{userdesktop}\ZapSpace"; Filename: "{app}\ZapSpace.exe"; IconFilename: "{app}\ZapSpace.ico"; AppUserModelID: "ASOFT.ZapSpace"; Tasks: desktopicon

[Run]
Filename: "{app}\ZapSpace.exe"; Description: "{cm:LaunchProgram,ZapSpace}"; Flags: nowait postinstall skipifsilent
