; SPDX-License-Identifier: GPL-3.0-or-later
; Inno Setup script for the Windows installer (built by the release workflow):
;   iscc /DVersion=1.0.0 /DSource=path\to\shackhub.exe packaging\windows\shackhub.iss
#ifndef Version
  #define Version "0.0.0"
#endif
#ifndef Source
  #define Source "..\..\target\release\shackhub.exe"
#endif

[Setup]
AppId={{6D3C8B2E-5A41-4C1E-9E3F-5B1A2C7D4E80}
AppName=ShackHub
AppVersion={#Version}
AppPublisher=Fun4Hams
AppPublisherURL=https://github.com/Fun4Hams/ShackHub
DefaultDirName={autopf}\ShackHub
DefaultGroupName=ShackHub
; Per-user install by default: no admin rights needed.
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
LicenseFile=..\..\LICENSE
SetupIconFile=..\icons\shackhub.ico
UninstallDisplayIcon={app}\shackhub.exe
OutputDir=..\..\dist
OutputBaseFilename=ShackHub-{#Version}-setup
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
CloseApplications=yes

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked
Name: "autostart"; Description: "Start ShackHub when I log in"; GroupDescription: "Start:"

[Files]
Source: "{#Source}"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\examples\*"; DestDir: "{app}\examples"; Flags: ignoreversion recursesubdirs

[Icons]
; --background: no console window, only the tray icon; --open: show the
; web UI (also when ShackHub already runs).
Name: "{group}\ShackHub"; Filename: "{app}\shackhub.exe"; Parameters: "run --background --open"; IconFilename: "{app}\shackhub.exe"
Name: "{group}\Uninstall ShackHub"; Filename: "{uninstallexe}"
Name: "{autodesktop}\ShackHub"; Filename: "{app}\shackhub.exe"; Parameters: "run --background --open"; IconFilename: "{app}\shackhub.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\shackhub.exe"; Parameters: "service install"; Flags: runhidden; Tasks: autostart; StatusMsg: "Setting up the start at login..."
Filename: "{app}\shackhub.exe"; Parameters: "run --background --open"; Description: "Start ShackHub now"; Flags: nowait postinstall skipifsilent; Tasks: not autostart

[UninstallRun]
Filename: "{app}\shackhub.exe"; Parameters: "service uninstall"; Flags: runhidden; RunOnceId: "RemoveAutostart"
