; Inno Setup 6 installer script for Avarum (Windows x64).
;
; Build example (from repository root in PowerShell):
;   iscc /DAppVersion=0.1.0 /DAppNumericVersion=0.1.0.0 `
;     /DSourceExe="$((Resolve-Path target\release\avarum.exe).ProviderPath)" `
;     /DOutputDir="$((Resolve-Path dist).ProviderPath)" `
;     /DOutputBaseFilename=avarum-v0.1.0-windows-x64-setup `
;     packaging\windows\avarum.iss

#ifndef AppVersion
  #error "AppVersion must be defined (e.g. /DAppVersion=0.1.0)"
#endif

#ifndef AppNumericVersion
  #define AppNumericVersion AppVersion + ".0"
#endif

#ifndef SourceExe
  #define SourceExe "..\..\target\release\avarum.exe"
#endif

#ifndef OutputDir
  #define OutputDir "..\..\dist"
#endif

#ifndef OutputBaseFilename
  #define OutputBaseFilename "avarum-v" + AppVersion + "-windows-x64-setup"
#endif

[Setup]
AppId={{BFCA4B23-822D-441F-887A-50EB247506EB}
AppName=Avarum
AppVersion={#AppVersion}
AppVerName=Avarum {#AppVersion}
AppPublisher=agoratopia
AppPublisherURL=https://github.com/agoratopia/avarum
AppSupportURL=https://github.com/agoratopia/avarum/issues
AppUpdatesURL=https://github.com/agoratopia/avarum/releases
DefaultDirName={autopf}\Avarum
DefaultGroupName=Avarum
DisableProgramGroupPage=yes
AllowNoIcons=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog commandline
AppMutex=Local\Avarum.SingleInstance.v1
CloseApplications=yes
RestartApplications=no
LicenseFile=..\..\LICENSE
SetupIconFile=..\..\crates\avarum-desktop\assets\icon.ico
UninstallDisplayIcon={app}\avarum.exe
UninstallDisplayName=Avarum
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
ChangesAssociations=no
ChangesEnvironment=no
OutputDir={#OutputDir}
OutputBaseFilename={#OutputBaseFilename}
VersionInfoVersion={#AppNumericVersion}
VersionInfoTextVersion={#AppNumericVersion}
VersionInfoProductName=Avarum
VersionInfoProductVersion={#AppNumericVersion}
VersionInfoProductTextVersion={#AppVersion}
VersionInfoCompany=agoratopia
VersionInfoDescription=Avarum Installer
VersionInfoCopyright=Copyright (c) 2026 agoratopia

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#SourceExe}"; DestDir: "{app}"; DestName: "avarum.exe"; Flags: ignoreversion
Source: "..\..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\THIRD_PARTY_NOTICES.md"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Avarum"; Filename: "{app}\avarum.exe"
Name: "{autodesktop}\Avarum"; Filename: "{app}\avarum.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\avarum.exe"; Description: "{cm:LaunchProgram,Avarum}"; Flags: nowait postinstall skipifsilent runasoriginaluser
Filename: "{app}\avarum.exe"; Flags: nowait postinstall runasoriginaluser; Check: ShouldRelaunchAfterSilentInstall

[Code]
const
  SYNCHRONIZE = $00100000;
  WAIT_PARENT_TIMEOUT_MS = 15000;

function OpenProcess(dwDesiredAccess: DWORD; bInheritHandle: BOOL; dwProcessId: DWORD): THandle;
  external 'OpenProcess@kernel32.dll stdcall setuponly';
function WaitForSingleObject(hHandle: THandle; dwMilliseconds: DWORD): DWORD;
  external 'WaitForSingleObject@kernel32.dll stdcall setuponly';
function CloseHandle(hObject: THandle): BOOL;
  external 'CloseHandle@kernel32.dll stdcall setuponly';

function HasCmdLineFlag(const Flag: string): Boolean;
var
  I: Integer;
begin
  Result := False;
  for I := 1 to ParamCount do
  begin
    if CompareText(ParamStr(I), Flag) = 0 then
    begin
      Result := True;
      Exit;
    end;
  end;
end;

function ShouldRelaunchAfterSilentInstall: Boolean;
begin
  Result := WizardSilent() and HasCmdLineFlag('/RELAUNCH');
end;

function InitializeSetup(): Boolean;
var
  PidText: string;
  Pid: Int64;
  ProcHandle: THandle;
begin
  PidText := Trim(ExpandConstant('{param:WAITPID|}'));
  Pid := StrToInt64Def(PidText, 0);
  if (Pid > 0) and (Pid <= 4294967295) then
  begin
    ProcHandle := OpenProcess(SYNCHRONIZE, False, Pid);
    if ProcHandle <> 0 then
    begin
      try
        WaitForSingleObject(ProcHandle, WAIT_PARENT_TIMEOUT_MS);
      finally
        CloseHandle(ProcHandle);
      end;
    end;
  end;
  Result := True;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  AppDataDir: string;
  LocalDataDir: string;
  HasAppData: Boolean;
  HasLocalData: Boolean;
  DirsList: string;
  Prompt: string;
begin
  if (CurUninstallStep = usPostUninstall) and (not UninstallSilent()) then
  begin
    AppDataDir := ExpandConstant('{userappdata}\avarum');
    LocalDataDir := ExpandConstant('{localappdata}\avarum');
    HasAppData := DirExists(AppDataDir);
    HasLocalData := DirExists(LocalDataDir);
    if HasAppData or HasLocalData then
    begin
      DirsList := '';
      if HasAppData then
        DirsList := DirsList + '  ' + AppDataDir + #13#10;
      if HasLocalData then
        DirsList := DirsList + '  ' + LocalDataDir + #13#10;
      Prompt :=
        'Do you also want to remove your saved Avarum settings, credentials, local history, and WebView cache?' + #13#10 + #13#10 +
        'This deletes:' + #13#10 +
        DirsList + #13#10 +
        'Exported Path of Exile loot filter files are not affected.' + #13#10 +
        'Select No to keep your data for future installations.';
      if SuppressibleMsgBox(Prompt, mbConfirmation, MB_YESNO or MB_DEFBUTTON2, IDNO) = IDYES then
      begin
        if HasAppData then
          DelTree(AppDataDir, True, True, True);
        if HasLocalData then
          DelTree(LocalDataDir, True, True, True);
      end;
    end;
  end;
end;
