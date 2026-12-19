; Astoria Windows Setup Installer (Inno Setup 6)
; Builds a self-contained per-user (zero-UAC by default) installer for Astoria.

#ifndef AppVersion
  #define AppVersion "0.1.0"
#endif
#ifndef SourceExe
  #define SourceExe "..\..\target\release\astoria.exe"
#endif
#ifndef LicenseFile
  #define LicenseFile "..\..\LICENSE"
#endif
#ifndef OutDir
  #define OutDir "..\..\dist"
#endif

[Setup]
AppId={{B4E9A1D2-7C3F-4E2A-9D6B-2F18C7A4E910}
AppName=Astoria
AppVersion={#AppVersion}
AppVerName=Astoria {#AppVersion}
AppPublisher=skier
AppPublisherURL=https://github.com/skierrz/astoria
AppSupportURL=https://github.com/skierrz/astoria/issues
AppUpdatesURL=https://github.com/skierrz/astoria/releases
DefaultDirName={autopf}\Astoria
DefaultGroupName=Astoria
DisableProgramGroupPage=yes
LicenseFile={#LicenseFile}
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
CloseApplications=yes
RestartApplications=no
OutputDir={#OutDir}
OutputBaseFilename=Astoria-Setup-x64
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
UninstallDisplayIcon={app}\astoria.exe
UninstallDisplayName=Astoria

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#SourceExe}"; DestDir: "{app}"; DestName: "astoria.exe"; Flags: ignoreversion
Source: "{#LicenseFile}"; DestDir: "{app}"; DestName: "LICENSE.txt"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Astoria"; Filename: "{app}\astoria.exe"
Name: "{autodesktop}\Astoria"; Filename: "{app}\astoria.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\astoria.exe"; Description: "{cm:LaunchProgram,Astoria}"; Flags: nowait postinstall skipifsilent
Filename: "{app}\astoria.exe"; Flags: nowait skipifnotsilent; Check: WantsSilentRelaunch

[Code]
function WantsSilentRelaunch: Boolean;
begin
  Result := ExpandConstant('{param:relaunch|0}') = '1';
end;
