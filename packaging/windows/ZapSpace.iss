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
; Links of wa.me and t.me open here (link.rs). Left to choose: it takes them from WhatsApp and
; Telegram Desktop, when those are installed.
Name: "links"; Description: "Abrir links do WhatsApp e do Telegram (wa.me, t.me) no ZapSpace"

[Files]
; The window and its helpers: the command-line tool (zapspace.exe) is for development.
Source: "{#Source}\zapspace-ui.exe"; DestDir: "{app}"; DestName: "ZapSpace.exe"; Flags: ignoreversion
; The camera of video calls, beside the window, where sight.rs looks for it.
Source: "{#Source}\zapspace-webcam.exe"; DestDir: "{app}"; Flags: ignoreversion
; What plays the received videos, beside the window, where film.rs looks for it.
Source: "{#Source}\zapspace-player.exe"; DestDir: "{app}"; Flags: ignoreversion
; What writes down the audio messages, beside the window, where scribe.rs looks for it. Its
; speech model is not in here: the window brings it once, to the user's data folder.
Source: "{#Source}\zapspace-whisper.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "ZapSpace.ico"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
; The name of this shortcut is what desk.rs looks for to know it may use the identity.
Name: "{userprograms}\ZapSpace"; Filename: "{app}\ZapSpace.exe"; IconFilename: "{app}\ZapSpace.ico"; AppUserModelID: "ASOFT.ZapSpace"
Name: "{userdesktop}\ZapSpace"; Filename: "{app}\ZapSpace.exe"; IconFilename: "{app}\ZapSpace.ico"; AppUserModelID: "ASOFT.ZapSpace"; Tasks: desktopicon

[Registry]
Root: HKCU; Subkey: "Software\Classes\whatsapp"; ValueType: string; ValueName: ""; ValueData: "URL:WhatsApp"; Flags: uninsdeletekey; Tasks: links
Root: HKCU; Subkey: "Software\Classes\whatsapp"; ValueType: string; ValueName: "URL Protocol"; ValueData: ""; Tasks: links
Root: HKCU; Subkey: "Software\Classes\whatsapp\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\ZapSpace.exe"" ""%1"""; Tasks: links
Root: HKCU; Subkey: "Software\Classes\tg"; ValueType: string; ValueName: ""; ValueData: "URL:Telegram"; Flags: uninsdeletekey; Tasks: links
Root: HKCU; Subkey: "Software\Classes\tg"; ValueType: string; ValueName: "URL Protocol"; ValueData: ""; Tasks: links
Root: HKCU; Subkey: "Software\Classes\tg\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\ZapSpace.exe"" ""%1"""; Tasks: links

[Run]
Filename: "{app}\ZapSpace.exe"; Description: "{cm:LaunchProgram,ZapSpace}"; Flags: nowait postinstall skipifsilent
