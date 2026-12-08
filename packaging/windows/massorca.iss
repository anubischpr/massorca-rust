; MassOrca Windows per-user installer (ADR 0259, PLAT-01 / PLAT-27).
; Installs per-user under %LOCALAPPDATA%\Programs\MassOrca\app without administrator privileges
; and registers %LOCALAPPDATA%\Programs\MassOrca\bin\massorca.cmd on the user PATH via `massorca cli install`.

#ifndef AppVersion
  #define AppVersion "0.1.0"
#endif

#ifndef StagingDir
  #define StagingDir "..\..\dist\windows-installer-staging"
#endif

#ifndef OutputDir
  #define OutputDir "..\..\dist\windows-installer"
#endif

#ifndef OutputBaseFilename
  #define OutputBaseFilename "massorca-windows-setup"
#endif

[Setup]
AppId={{7B6F5C4E-8F1A-4D63-9C4E-3A5B8D9E2F10}
AppName=MassOrca
AppVersion={#AppVersion}
AppVerName=MassOrca {#AppVersion}
DefaultDirName={localappdata}\Programs\MassOrca\app
DisableDirPage=auto
UsePreviousAppDir=yes
DisableProgramGroupPage=yes
DefaultGroupName=MassOrca
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
; Keep running background services and ADR 0241 relocated terminal-host processes alive during upgrades.
CloseApplications=no
ChangesEnvironment=yes
OutputDir={#OutputDir}
OutputBaseFilename={#OutputBaseFilename}
SetupIconFile={#StagingDir}\massorca.ico
UninstallDisplayIcon={app}\massorca-desktop.exe
UninstallDisplayName=MassOrca
Compression=lzma2/normal
SolidCompression=yes
WizardStyle=modern

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "addtopath"; Description: "Add massorca CLI to your user PATH (%LOCALAPPDATA%\Programs\MassOrca\bin)"; GroupDescription: "Command-line integration:"
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#StagingDir}\massorca.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StagingDir}\massorca-desktop.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StagingDir}\resources\*"; DestDir: "{app}\resources"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{autoprograms}\MassOrca"; Filename: "{app}\massorca-desktop.exe"
Name: "{autodesktop}\MassOrca"; Filename: "{app}\massorca-desktop.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\massorca.exe"; Parameters: "cli install"; Flags: runhidden waituntilterminated; Tasks: addtopath; StatusMsg: "Registering massorca CLI on your user PATH..."
Filename: "{app}\massorca-desktop.exe"; Description: "{cm:LaunchProgram,MassOrca}"; Flags: nowait postinstall skipifsilent unchecked

[UninstallRun]
Filename: "{app}\massorca.exe"; Parameters: "cli uninstall"; Flags: runhidden waituntilterminated; RunOnceId: "MassOrcaCliUninstall"

[UninstallDelete]
Type: files; Name: "{app}\.massorca.previous.*.exe"
Type: files; Name: "{app}\.massorca.*.partial"
Type: files; Name: "{app}\massorca-desktop.previous.*.exe"
Type: dirifempty; Name: "{app}"
Type: dirifempty; Name: "{localappdata}\Programs\MassOrca"

[Code]
procedure CleanupMatchingFiles(const Dir, Pattern: string);
var
  FindRec: TFindRec;
begin
  if FindFirst(AddBackslash(Dir) + Pattern, FindRec) then
  begin
    try
      repeat
        if (FindRec.Attributes and FILE_ATTRIBUTE_DIRECTORY) = 0 then
          DeleteFile(AddBackslash(Dir) + FindRec.Name);
      until not FindNext(FindRec);
    finally
      FindClose(FindRec);
    end;
  end;
end;

function MoveAsideIfLocked(const Path, Prefix: string): Boolean;
var
  Index: Integer;
  Backup: string;
begin
  Result := True;
  if not FileExists(Path) then
    Exit;
  if DeleteFile(Path) then
    Exit;
  for Index := 0 to 99 do
  begin
    Backup := AddBackslash(ExtractFileDir(Path)) + Prefix + IntToStr(Index) + '.exe';
    if not FileExists(Backup) then
    begin
      Result := RenameFile(Path, Backup);
      Exit;
    end;
  end;
  Result := False;
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  AppDir: string;
begin
  AppDir := ExpandConstant('{app}');
  if CurStep = ssInstall then
  begin
    CleanupMatchingFiles(AppDir, '.massorca.previous.*.exe');
    CleanupMatchingFiles(AppDir, '.massorca.*.partial');
    CleanupMatchingFiles(AppDir, 'massorca-desktop.previous.*.exe');
    MoveAsideIfLocked(AddBackslash(AppDir) + 'massorca.exe', '.massorca.previous.');
    MoveAsideIfLocked(AddBackslash(AppDir) + 'massorca-desktop.exe', 'massorca-desktop.previous.');
  end
  else if CurStep = ssPostInstall then
  begin
    CleanupMatchingFiles(AppDir, '.massorca.previous.*.exe');
    CleanupMatchingFiles(AppDir, 'massorca-desktop.previous.*.exe');
  end;
end;
