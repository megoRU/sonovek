#ifndef AppVersion
  #error AppVersion must be supplied by the build
#endif
#ifndef AssetsDir
  #error AssetsDir must point to the Cargo build script output directory
#endif

[Setup]
AppId=com.sonovek.studio
AppName=Sonovek
AppVersion={#AppVersion}
AppPublisher=megoRU
AppPublisherURL=https://github.com/megoRU/sonovek
AppUpdatesURL=https://github.com/megoRU/sonovek/releases
VersionInfoVersion={#AppVersion}.0
VersionInfoProductVersion={#AppVersion}.0
VersionInfoDescription=Sonovek Setup
DefaultDirName={localappdata}\Programs\Sonovek
DisableProgramGroupPage=yes
DisableDirPage=auto
DisableWelcomePage=no
ShowLanguageDialog=no
UsePreviousTasks=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.17763
UninstallDisplayIcon={app}\sonovek.exe
SetupIconFile={#AssetsDir}\sonovek.ico
WizardStyle=modern dynamic
WizardImageFile={#AssetsDir}\wizard.png
WizardImageFileDynamicDark={#AssetsDir}\wizard.png
WizardSmallImageFile={#AssetsDir}\wizard-small.png
WizardSmallImageFileDynamicDark={#AssetsDir}\wizard-small.png
OutputDir=..\dist
OutputBaseFilename=Sonovek-{#AppVersion}-x64-Setup
Compression=lzma2
SolidCompression=yes
SetupMutex=SonovekSetup
CloseApplications=no
RestartApplications=no

[Languages]
Name: "russian"; MessagesFile: "compiler:Languages\Russian.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked checkedonce; Check: not IsUpdate

[Files]
Source: "..\target\release\sonovek.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"; Flags: ignoreversion
Source: "..\vendor\LICENSE-LUCIDE"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Sonovek"; Filename: "{app}\sonovek.exe"; AppUserModelID: "com.sonovek.studio"
Name: "{autodesktop}\Sonovek"; Filename: "{app}\sonovek.exe"; Tasks: desktopicon; AppUserModelID: "com.sonovek.studio"

[Run]
Filename: "{app}\sonovek.exe"; Description: "{cm:LaunchProgram,Sonovek}"; Flags: nowait postinstall skipifsilent
Filename: "{app}\sonovek.exe"; Flags: nowait skipifnotsilent; Check: IsUpdate

[Code]
function OpenProcess(Access: Cardinal; Inherit: Boolean; PID: Cardinal): THandle;
  external 'OpenProcess@kernel32.dll stdcall';
function WaitForSingleObject(Handle: THandle; Timeout: Cardinal): Cardinal;
  external 'WaitForSingleObject@kernel32.dll stdcall';
function CloseHandle(Handle: THandle): Boolean;
  external 'CloseHandle@kernel32.dll stdcall';

function IsUpdate: Boolean;
begin
  Result := StrToIntDef(ExpandConstant('{param:UPDATEPID|0}'), 0) > 0;
end;

function InitializeSetup: Boolean;
var
  Parent: THandle;
begin
  Result := True;
  if not IsUpdate then Exit;
  { SYNCHRONIZE only. Never terminate the editor or another open instance. }
  Parent := OpenProcess($00100000, False, StrToInt(ExpandConstant('{param:UPDATEPID}')));
  if Parent = 0 then Exit;  { Already exited }
  try
    Result := WaitForSingleObject(Parent, 60000) = 0;
  finally
    CloseHandle(Parent);
  end;
end;
