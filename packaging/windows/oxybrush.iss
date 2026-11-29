; Inno Setup script for the OxyBrush Windows installer.
;
; Built in CI by .github/workflows/release.yml:
;   iscc /DAppVersion=0.0.1-alpha /DNumericVersion=0.0.1.0 /DSourceDir=<dir with oxybrush.exe> packaging\windows\oxybrush.iss
;
; Installs per-user by default (no admin prompt); the user may choose an
; all-users install instead. Adds Start-menu (and optional desktop)
; shortcuts, an uninstaller, and an optional .oxb project-file association.
; Define BetaChannel when building an installer for the OxyBrush-Beta repo.

#ifndef AppVersion
  #define AppVersion "0.0.0-dev"
#endif
#ifndef NumericVersion
  #define NumericVersion "0.0.0.0"
#endif
#ifndef SourceDir
  #define SourceDir "..\..\target\x86_64-pc-windows-msvc\dist"
#endif
#define RepoRoot "..\.."

; Keep each edition's AppId fixed across upgrades. Stable retains its original ID.
#ifdef BetaChannel
  #define ProductId "{{D90749BA-5889-4C51-BAB3-B61DBBDDEA90}"
  #define ProductName "OxyBrush Beta"
  #define Repository "https://github.com/crisprintsstuff/OxyBrush-Beta"
  #define Executable "oxybrush-beta.exe"
  #define OtherExecutable "oxybrush.exe"
  #define ProjectProgId "OxyBrushBeta.Project"
  #define AssociationFlags "; Flags: unchecked"
#else
  #define ProductId "{{66DE57B5-04C1-4FDB-93CD-ED8EAEA50F14}"
  #define ProductName "OxyBrush"
  #define Repository "https://github.com/crisprintsstuff/OxyBrush"
  #define Executable "oxybrush.exe"
  #define OtherExecutable "oxybrush-beta.exe"
  #define ProjectProgId "OxyBrush.Project"
  #define AssociationFlags ""
#endif

[Setup]
AppId={#ProductId}
AppName={#ProductName}
AppVersion={#AppVersion}
AppVerName={#ProductName} {#AppVersion}
AppPublisher=The OxyBrush Contributors
AppPublisherURL={#Repository}
AppSupportURL={#Repository}/issues
AppUpdatesURL={#Repository}/releases
VersionInfoVersion={#NumericVersion}
VersionInfoProductName={#ProductName}
VersionInfoDescription={#ProductName} installer
DefaultDirName={autopf}\{#ProductName}
DisableDirPage=no
DefaultGroupName={#ProductName}
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
ChangesAssociations=yes
UninstallDisplayIcon={app}\{#Executable}
UninstallDisplayName={#ProductName} {#AppVersion}
SetupIconFile={#RepoRoot}\packaging\icons\oxybrush.ico
WizardStyle=modern
Compression=lzma2/max
SolidCompression=yes
OutputDir={#RepoRoot}\dist
OutputBaseFilename=OxyBrush-{#AppVersion}-windows-x86_64-setup

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked
Name: "associate"; Description: "Open OxyBrush projects (.oxb) with {#ProductName}"; GroupDescription: "File associations:"{#AssociationFlags}

[Files]
Source: "{#SourceDir}\oxybrush.exe"; DestDir: "{app}"; DestName: "{#Executable}"; Flags: ignoreversion
Source: "{#RepoRoot}\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#RepoRoot}\LICENSE-MIT"; DestDir: "{app}"; DestName: "LICENSE-MIT.txt"; Flags: ignoreversion
Source: "{#RepoRoot}\LICENSE-APACHE"; DestDir: "{app}"; DestName: "LICENSE-APACHE.txt"; Flags: ignoreversion
Source: "{#RepoRoot}\crates\oxy-app\assets\fonts\OFL.txt"; DestDir: "{app}"; DestName: "LICENSE-Inter-font-OFL.txt"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\{#ProductName}"; Filename: "{app}\{#Executable}"
Name: "{autodesktop}\{#ProductName}"; Filename: "{app}\{#Executable}"; Tasks: desktopicon

[Registry]
; .oxb association, written to HKCU or HKLM depending on the install mode.
Root: HKA; Subkey: "Software\Classes\.oxb\OpenWithProgids"; ValueType: string; ValueName: "{#ProjectProgId}"; ValueData: ""; Flags: uninsdeletevalue; Tasks: associate
Root: HKA; Subkey: "Software\Classes\{#ProjectProgId}"; ValueType: string; ValueName: ""; ValueData: "{#ProductName} project"; Flags: uninsdeletekey; Tasks: associate
Root: HKA; Subkey: "Software\Classes\{#ProjectProgId}\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: "{app}\{#Executable},0"; Tasks: associate
Root: HKA; Subkey: "Software\Classes\{#ProjectProgId}\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\{#Executable}"" ""%1"""; Tasks: associate
Root: HKA; Subkey: "Software\Classes\Applications\{#Executable}\SupportedTypes"; ValueType: string; ValueName: ".oxb"; ValueData: ""; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\Applications\{#Executable}\SupportedTypes"; ValueType: string; ValueName: ".obj"; ValueData: ""
Root: HKA; Subkey: "Software\Classes\Applications\{#Executable}\SupportedTypes"; ValueType: string; ValueName: ".stl"; ValueData: ""

[Run]
Filename: "{app}\{#Executable}"; Description: "{cm:LaunchProgram,{#ProductName}}"; Flags: nowait postinstall skipifsilent

[Code]
function InstallFolderError(Directory: String): String;
begin
  Result := '';
  if FileExists(AddBackslash(Directory) + '{#OtherExecutable}') then
    Result := 'This folder contains another OxyBrush installation. Choose a different folder for {#ProductName}.';
end;

function NextButtonClick(CurPageID: Integer): Boolean;
var
  Error: String;
begin
  Result := True;
  if (CurPageID = wpSelectDir) and not WizardSilent then
  begin
    Error := InstallFolderError(WizardDirValue);
    if Error <> '' then
    begin
      MsgBox(Error, mbError, MB_OK);
      Result := False;
    end;
  end;
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  Result := InstallFolderError(WizardDirValue);
  if Result <> '' then
    Log(Result);
end;
