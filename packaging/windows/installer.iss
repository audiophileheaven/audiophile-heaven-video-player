; SPDX-License-Identifier: GPL-3.0-or-later
; The installer of the Windows folder (scripts/windows.sh package), by Inno Setup 6. For one person, without an administrator; Windows'
; own list "Open with" offers the player for these types, and nothing that was chosen before is changed. Uninstalling takes away what
; this put there and nothing else: settings and places in films stay.
;   ISCC /DFolder="...\Audiophile Heaven Video Player" /DVersion=0.3.0.r1.gabc /DNumbers=0.3.0.1 /O<out> installer.iss
#define Name "Audiophile Heaven Video Player"
#define Exe Name + ".exe"
#define Id "AudiophileHeaven.VideoPlayer"
#define Keys "Software\Audiophile Heaven\Video Player"

[Setup]
AppId={{6B0B3C52-6F0B-4C39-9B5B-2E7E0D6D5B61}
AppName={#Name}
AppVersion={#Version}
AppPublisher=Audiophile Heaven
AppPublisherURL=https://www.audiophile-heaven.com
VersionInfoVersion={#Numbers}
PrivilegesRequired=lowest
DefaultDirName={autopf}\{#Name}
DisableProgramGroupPage=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
ChangesAssociations=yes
CloseApplications=yes
RestartApplications=no
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
SetupIconFile=ah-player.ico
UninstallDisplayIcon={app}\{#Exe}
UninstallDisplayName={#Name}
OutputBaseFilename=Audiophile-Heaven-Video-Player-{#Version}-setup

[Tasks]
Name: desktop; Description: "{cm:CreateDesktopIcon}"; Flags: unchecked

[Files]
Source: "{#Folder}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{autoprograms}\{#Name}"; Filename: "{app}\{#Exe}"
Name: "{autodesktop}\{#Name}"; Filename: "{app}\{#Exe}"; Tasks: desktop

[Registry]
Root: HKA; Subkey: "Software\Classes\{#Id}"; ValueType: string; ValueData: "Video"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\{#Id}\DefaultIcon"; ValueType: string; ValueData: "{app}\{#Exe},0"
Root: HKA; Subkey: "Software\Classes\{#Id}\shell\open\command"; ValueType: string; ValueData: """{app}\{#Exe}"" ""%1"""
Root: HKA; Subkey: "Software\Classes\Applications\{#Exe}"; ValueType: string; ValueName: "FriendlyAppName"; ValueData: "{#Name}"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\Applications\{#Exe}\shell\open\command"; ValueType: string; ValueData: """{app}\{#Exe}"" ""%1"""
Root: HKA; Subkey: "Software\Audiophile Heaven"; Flags: uninsdeletekeyifempty
Root: HKA; Subkey: "{#Keys}"; Flags: uninsdeletekey
Root: HKA; Subkey: "{#Keys}\Capabilities"; ValueType: string; ValueName: "ApplicationName"; ValueData: "{#Name}"
Root: HKA; Subkey: "{#Keys}\Capabilities"; ValueType: string; ValueName: "ApplicationDescription"; ValueData: "Plays videos and music"
Root: HKA; Subkey: "Software\RegisteredApplications"; ValueType: string; ValueName: "{#Name}"; ValueData: "{#Keys}\Capabilities"; Flags: uninsdeletevalue
#define Types "mkv|webm|mp4|m4v|mov|avi|wmv|flv|mpg|mpeg|ts|m2ts|mts|vob|ogv|3gp|"
#sub OneType
  #define T Copy(Types, 1, Pos("|", Types) - 1)
Root: HKA; Subkey: "Software\Classes\Applications\{#Exe}\SupportedTypes"; ValueType: string; ValueName: ".{#T}"; ValueData: ""
Root: HKA; Subkey: "{#Keys}\Capabilities\FileAssociations"; ValueType: string; ValueName: ".{#T}"; ValueData: "{#Id}"
Root: HKA; Subkey: "Software\Classes\.{#T}\OpenWithProgids"; ValueType: string; ValueName: "{#Id}"; ValueData: ""; Flags: uninsdeletevalue uninsdeletekeyifempty
  #expr Types = Copy(Types, Pos("|", Types) + 1, 1000)
#endsub
#for {0; Len(Types) > 0; 0} OneType

[Code]
// The player holds this name while it runs (fault.rs). Without this the program's own files stayed behind, and Windows forgot them.
function InitializeUninstall(): Boolean;
begin
  Result := True;
  while Result and CheckForMutexes('AudiophileHeavenVideoPlayer') do
    Result := SuppressibleMsgBox('{#Name} is open. Close it, then choose OK.', mbInformation, MB_OKCANCEL, IDCANCEL) = IDOK;
end;

[Run]
Filename: "{app}\{#Exe}"; Description: "{cm:LaunchProgram,{#Name}}"; Flags: nowait postinstall skipifsilent
