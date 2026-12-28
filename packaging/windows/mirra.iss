; Mirra Windows x64 Installer Script (Inno Setup 6)
; Production Readiness Contract:
;   - Canonical per-user installation (PrivilegesRequired=lowest, no admin override mismatch)
;   - Opt-in User PATH entry with explicit ownership tracking (only removes entries added by installer)
;   - Preserves %LOCALAPPDATA%\Mirra user configuration & pairings across upgrade/uninstall
;   - Native CloseApplications file-in-use handling (no wildcard process kill)
;   - Stages full LICENSE-MIT, LICENSE-APACHE and THIRD-PARTY-NOTICES.txt

#ifndef AppVersion
  #define AppVersion "0.0.2"
#endif
#ifndef SourceDir
  #define SourceDir "..\..\dist\stage"
#endif
#ifndef OutputDir
  #define OutputDir "..\..\dist"
#endif
#ifndef OutputBaseFilename
  #define OutputBaseFilename "Mirra-v" + AppVersion + "-windows-x64-setup"
#endif

[Setup]
AppId={{D12FDEF1-6274-4F8E-88C2-8CADD0834D6F}
AppName=Mirra
AppVersion={#AppVersion}
AppVerName=Mirra v{#AppVersion}
AppPublisher=Mirra
DefaultDirName={userpf}\Mirra
DefaultGroupName=Mirra
AllowNoIcons=yes
LicenseFile={#SourceDir}\LICENSE-MIT
OutputDir={#OutputDir}
OutputBaseFilename={#OutputBaseFilename}
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
PrivilegesRequired=lowest
CloseApplications=yes
RestartApplications=yes
ChangesEnvironment=yes
UninstallDisplayIcon={app}\mirra.exe
UninstallDisplayName=Mirra v{#AppVersion}
#ifdef IconFile
SetupIconFile={#IconFile}
#endif
#ifdef SignToolCommand
SignTool=mirrasign
SignedUninstaller=yes
#endif

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "Create a &Desktop shortcut"; GroupDescription: "Additional shortcuts:"
Name: "addtopath"; Description: "Add &Mirra CLI (mirra.exe) to current user PATH"; GroupDescription: "Developer tools:"; Flags: unchecked

[Files]
Source: "{#SourceDir}\mirra.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\LICENSE-MIT"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\LICENSE-APACHE"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\THIRD-PARTY-NOTICES.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\mirra_ffmpeg.dll"; DestDir: "{app}"; Flags: ignoreversion skipifsourcedoesntexist
Source: "{#SourceDir}\licenses\*"; DestDir: "{app}\licenses"; Flags: ignoreversion

[Icons]
Name: "{group}\Mirra"; Filename: "{app}\mirra.exe"; Comment: "Control an iPhone from this PC"
Name: "{group}\Uninstall Mirra"; Filename: "{uninstallexe}"
Name: "{userdesktop}\Mirra"; Filename: "{app}\mirra.exe"; Tasks: desktopicon; Comment: "Control an iPhone from this PC"

[Run]
Filename: "{app}\mirra.exe"; Description: "Launch Mirra now"; Flags: nowait postinstall skipifsilent
; Mirra updates itself with /SILENT /UPDATE=1
Filename: "{app}\mirra.exe"; Flags: nowait skipifnotsilent; Check: IsUpdate

[Code]
const
  EnvKey = 'Environment';
  OwnershipKey = 'Software\Mirra';
  OwnedPathValue = 'OwnedPathEntry';
  // Held by Mirra while it runs (single_instance.rs)
  RunningMutex = 'Local\MirraControlHub';
  LongestWait = 20000;

function IsUpdate: Boolean;
begin
  Result := ExpandConstant('{param:UPDATE|0}') = '1';
end;

function InitializeSetup: Boolean;
var
  Waited: Integer;
begin
  Waited := 0;
  while IsUpdate and CheckForMutexes(RunningMutex) and (Waited < LongestWait) do
  begin
    Sleep(200);
    Waited := Waited + 200;
  end;
  Result := True;
end;

function NormalizeDir(Dir: string): string;
begin
  Result := Trim(Dir);
  while (Length(Result) > 3) and (Result[Length(Result)] = '\') do
    Delete(Result, Length(Result), 1);
end;

function PathContainsDir(Paths, Dir: string): Boolean;
var
  NormDir, Remaining, Entry: string;
  SepPos: Integer;
begin
  Result := False;
  NormDir := UpperCase(NormalizeDir(Dir));
  Remaining := Paths;
  while Remaining <> '' do
  begin
    SepPos := Pos(';', Remaining);
    if SepPos > 0 then
    begin
      Entry := Copy(Remaining, 1, SepPos - 1);
      Delete(Remaining, 1, SepPos);
    end else
    begin
      Entry := Remaining;
      Remaining := '';
    end;
    if UpperCase(NormalizeDir(Entry)) = NormDir then
    begin
      Result := True;
      exit;
    end;
  end;
end;

procedure AddToUserPathOwned(Dir: string);
var
  Paths, NormDir: string;
begin
  NormDir := NormalizeDir(Dir);
  if not RegQueryStringValue(HKEY_CURRENT_USER, EnvKey, 'Path', Paths) then
    Paths := '';

  // Do not claim ownership if the user already had this directory on PATH beforehand
  if PathContainsDir(Paths, NormDir) then
    exit;

  if (Paths <> '') and (Paths[Length(Paths)] <> ';') then
    Paths := Paths + ';';
  Paths := Paths + NormDir;

  if RegWriteExpandStringValue(HKEY_CURRENT_USER, EnvKey, 'Path', Paths) then
    RegWriteStringValue(HKEY_CURRENT_USER, OwnershipKey, OwnedPathValue, NormDir);
end;

procedure RemoveOwnedUserPath(Dir: string);
var
  Paths, OwnedDir, NormDir, Remaining, Entry, Rebuilt: string;
  SepPos: Integer;
begin
  if not RegQueryStringValue(HKEY_CURRENT_USER, OwnershipKey, OwnedPathValue, OwnedDir) then
    exit;

  NormDir := NormalizeDir(Dir);
  if UpperCase(NormalizeDir(OwnedDir)) <> UpperCase(NormDir) then
    exit;

  if RegQueryStringValue(HKEY_CURRENT_USER, EnvKey, 'Path', Paths) then
  begin
    Rebuilt := '';
    Remaining := Paths;
    while Remaining <> '' do
    begin
      SepPos := Pos(';', Remaining);
      if SepPos > 0 then
      begin
        Entry := Copy(Remaining, 1, SepPos - 1);
        Delete(Remaining, 1, SepPos);
      end else
      begin
        Entry := Remaining;
        Remaining := '';
      end;
      if (Trim(Entry) <> '') and (UpperCase(NormalizeDir(Entry)) <> UpperCase(NormDir)) then
      begin
        if Rebuilt <> '' then
          Rebuilt := Rebuilt + ';';
        Rebuilt := Rebuilt + Entry;
      end;
    end;
    RegWriteExpandStringValue(HKEY_CURRENT_USER, EnvKey, 'Path', Rebuilt);
  end;

  RegDeleteValue(HKEY_CURRENT_USER, OwnershipKey, OwnedPathValue);
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if (CurStep = ssPostInstall) and WizardIsTaskSelected('addtopath') then
    AddToUserPathOwned(ExpandConstant('{app}'));
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usPostUninstall then
    RemoveOwnedUserPath(ExpandConstant('{app}'));
end;
