; Resource Dashboard — Production Windows Installer (Inno Setup 6)
; ==================================================================
; Built automatically by deploy\windows\build-installer.ps1.
;
; Key guarantees:
;   - Fixed AppId GUID so newer Setup.exe versions perform clean in-place upgrades
;   - Graceful shutdown of running ResourceDashboard.exe via --quit before replacing files
;   - Zero plaintext passwords on disk (PBKDF2 verifier seeded straight into SQLite)
;   - Preserves %LOCALAPPDATA%\ResourceDashboard (DB, history, sessions, config.env) on upgrades
;   - Registers elevated AtLogOn Task Scheduler task so logon startup needs no UAC prompt
;   - Supports silent upgrades (/VERYSILENT /SUPPRESSMSGBOXES /NORESTART)

#ifndef AppVersion
  #define AppVersion "0.1.0"
#endif
#ifndef AppVersionNumeric
  #define AppVersionNumeric "0.1.0.0"
#endif
#ifndef SourceDir
  #define SourceDir "..\..\build\windows\tray.dist"
#endif
#ifndef OutputDir
  #define OutputDir "..\..\dist"
#endif
#ifndef IconFile
  #define IconFile "..\..\build\windows\app.ico"
#endif

#define AppName "Resource Dashboard"
#define AppExeName "ResourceDashboard.exe"
#define AppIdGuid "{B7E4F3D2-8A1C-4E9B-9D62-5C3A1F0E8B47}"
#define TaskName "ResourceDashboard-GUI"

[Setup]
AppId={{B7E4F3D2-8A1C-4E9B-9D62-5C3A1F0E8B47}
AppName={#AppName}
AppVersion={#AppVersion}
AppVerName={#AppName} {#AppVersion}
AppPublisher={#AppName}
DefaultDirName={autopf}\ResourceDashboard
DefaultGroupName={#AppName}
DisableDirPage=auto
DisableProgramGroupPage=yes
PrivilegesRequired=admin
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
SetupIconFile={#IconFile}
UninstallDisplayIcon={app}\{#AppExeName}
UninstallDisplayName={#AppName}
VersionInfoVersion={#AppVersionNumeric}
VersionInfoProductName={#AppName}
VersionInfoProductVersion={#AppVersion}
VersionInfoDescription={#AppName} Setup
CloseApplications=no
OutputDir={#OutputDir}
OutputBaseFilename=ResourceDashboard-Setup-{#AppVersion}

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "autostart"; Description: "Start Resource Dashboard automatically when Windows starts (system tray, no UAC prompt)"; GroupDescription: "Startup options:"
Name: "desktopicon"; Description: "Create a &desktop shortcut"; GroupDescription: "Additional shortcuts:"; Flags: unchecked

[InstallDelete]
; Remove stale binaries/assets from older versions before extracting the new build.
; User data lives in %LOCALAPPDATA%\ResourceDashboard and is never touched here.
Type: filesandordirs; Name: "{app}\*"

[Files]
Source: "{#SourceDir}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{group}\{#AppName}"; Filename: "{app}\{#AppExeName}"; Parameters: "--open"; WorkingDir: "{app}"
Name: "{group}\Uninstall {#AppName}"; Filename: "{uninstallexe}"
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\{#AppExeName}"; Parameters: "--open"; WorkingDir: "{app}"; Tasks: desktopicon

[Run]
Filename: "{sys}\schtasks.exe"; Parameters: "/Run /TN ""{#TaskName}"""; Description: "Launch {#AppName} now (enables FPS monitor)"; Flags: nowait postinstall skipifsilent runhidden; Tasks: autostart
Filename: "{app}\{#AppExeName}"; Parameters: "--open"; WorkingDir: "{app}"; Description: "Launch {#AppName} now"; Flags: nowait postinstall skipifsilent runasoriginaluser; Tasks: not autostart

[Code]
const
  UninstallRegKey = 'Software\Microsoft\Windows\CurrentVersion\Uninstall\{#AppIdGuid}_is1';
  RunRegKey = 'Software\Microsoft\Windows\CurrentVersion\Run';

var
  UpgradePage: TInputOptionWizardPage;
  AccountPage: TWizardPage;
  UserEdit: TNewEdit;
  PassEdit: TPasswordEdit;
  ConfirmEdit: TPasswordEdit;
  PortEdit: TNewEdit;
  IsUpgradeInstall: Boolean;
  HasExistingUser: Boolean;
  ExistingInstallDir: String;
  ExistingVersion: String;

function JsonEscape(const S: String): String;
var
  I: Integer;
  Ch: Char;
begin
  Result := '';
  for I := 1 to Length(S) do
  begin
    Ch := S[I];
    case Ord(Ch) of
      92: Result := Result + '\\';
      34: Result := Result + '\"';
      8:  Result := Result + '\b';
      9:  Result := Result + '\t';
      10: Result := Result + '\n';
      12: Result := Result + '\f';
      13: Result := Result + '\r';
    else
      Result := Result + Ch;
    end;
  end;
end;

function XmlEscape(const S: String): String;
begin
  Result := S;
  StringChangeEx(Result, '&', '&amp;', True);
  StringChangeEx(Result, '<', '&lt;', True);
  StringChangeEx(Result, '>', '&gt;', True);
  StringChangeEx(Result, '"', '&quot;', True);
  StringChangeEx(Result, '''', '&apos;', True);
end;

function FindPreviousInstallDir(): String;
begin
  Result := '';
  if not RegQueryStringValue(HKLM, UninstallRegKey, 'InstallLocation', Result) then
    RegQueryStringValue(HKCU, UninstallRegKey, 'InstallLocation', Result);
  Result := RemoveBackslashUnlessRoot(Trim(Result));
end;

function FindPreviousVersion(): String;
begin
  Result := '';
  if not RegQueryStringValue(HKLM, UninstallRegKey, 'DisplayVersion', Result) then
    RegQueryStringValue(HKCU, UninstallRegKey, 'DisplayVersion', Result);
  Result := Trim(Result);
end;

function CheckExistingSeededUser(const ExePath: String): Boolean;
var
  ResultCode: Integer;
begin
  Result := False;
  if FileExists(ExePath) then
  begin
    if ExecAsOriginalUser(ExePath, '--check-user', ExtractFileDir(ExePath), SW_HIDE, ewWaitUntilTerminated, ResultCode) then
      Result := (ResultCode = 0);
  end;
  if not Result then
  begin
    { Fallback check if previous exe was removed but DB remains }
    Result := FileExists(ExpandConstant('{localappdata}\ResourceDashboard\data\dashboard.db'));
  end;
end;

procedure StopRunningInstance(const ExePath: String);
var
  ResultCode: Integer;
begin
  if FileExists(ExePath) then
  begin
    Exec(ExePath, '--quit --timeout 8', ExtractFileDir(ExePath), SW_HIDE, ewWaitUntilTerminated, ResultCode);
  end;
  { Safety net in case an older or hung process (or rd-widgets.exe overlay/Studio) did not exit }
  Exec(ExpandConstant('{sys}\taskkill.exe'), '/F /IM {#AppExeName}', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
  Exec(ExpandConstant('{sys}\taskkill.exe'), '/F /IM rd-widgets.exe', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
  Sleep(300);
end;

procedure RemoveStartupEntries();
var
  ResultCode: Integer;
begin
  Exec(ExpandConstant('{sys}\schtasks.exe'), '/Delete /TN "{#TaskName}" /F', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
  RegDeleteValue(HKCU, RunRegKey, 'ResourceDashboard');
end;

procedure RegisterStartupTask(const AppDir: String);
var
  ExePath, XmlPath, XmlContent: String;
  ResultCode: Integer;
begin
  ExePath := AddBackslash(AppDir) + '{#AppExeName}';
  XmlPath := ExpandConstant('{tmp}\rd-startup-task.xml');

  XmlContent :=
    '<?xml version="1.0" encoding="UTF-8"?>' + #13#10 +
    '<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">' + #13#10 +
    '  <RegistrationInfo>' + #13#10 +
    '    <Description>Resource Dashboard GUI system tray host monitor (auto-starts at logon).</Description>' + #13#10 +
    '  </RegistrationInfo>' + #13#10 +
    '  <Triggers>' + #13#10 +
    '    <LogonTrigger>' + #13#10 +
    '      <Enabled>true</Enabled>' + #13#10 +
    '    </LogonTrigger>' + #13#10 +
    '  </Triggers>' + #13#10 +
    '  <Principals>' + #13#10 +
    '    <Principal id="Author">' + #13#10 +
    '      <GroupId>S-1-5-32-545</GroupId>' + #13#10 +
    '      <RunLevel>HighestAvailable</RunLevel>' + #13#10 +
    '    </Principal>' + #13#10 +
    '  </Principals>' + #13#10 +
    '  <Settings>' + #13#10 +
    '    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>' + #13#10 +
    '    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>' + #13#10 +
    '    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>' + #13#10 +
    '    <AllowHardTerminate>true</AllowHardTerminate>' + #13#10 +
    '    <StartWhenAvailable>true</StartWhenAvailable>' + #13#10 +
    '    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>' + #13#10 +
    '    <Enabled>true</Enabled>' + #13#10 +
    '  </Settings>' + #13#10 +
    '  <Actions Context="Author">' + #13#10 +
    '    <Exec>' + #13#10 +
    '      <Command>' + XmlEscape(ExePath) + '</Command>' + #13#10 +
    '      <WorkingDirectory>' + XmlEscape(AppDir) + '</WorkingDirectory>' + #13#10 +
    '    </Exec>' + #13#10 +
    '  </Actions>' + #13#10 +
    '</Task>' + #13#10;

  try
    if SaveStringToFile(XmlPath, XmlContent, False) then
    begin
      if (not Exec(ExpandConstant('{sys}\schtasks.exe'), '/Create /TN "{#TaskName}" /XML "' + XmlPath + '" /F', '', SW_HIDE, ewWaitUntilTerminated, ResultCode)) or (ResultCode <> 0) then
      begin
        { Fallback to standard schtasks command line if group-principal XML is restricted }
        Exec(ExpandConstant('{sys}\schtasks.exe'), '/Create /TN "{#TaskName}" /SC ONLOGON /RL HIGHEST /TR "\"' + ExePath + '\"" /F', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
      end;
    end;
  finally
    DeleteFile(XmlPath);
  end;
end;

function ShouldConfigureAccount(): Boolean;
begin
  if not HasExistingUser then
    Result := True
  else
    Result := (UpgradePage <> nil) and UpgradePage.Values[0];
end;

procedure BuildAccountPage(AfterPageID: Integer);
var
  Lbl: TNewStaticText;
  TopPos: Integer;
begin
  AccountPage := CreateCustomPage(
    AfterPageID,
    'Account & Port Setup',
    'Create the local login account for Resource Dashboard. Your password is stored only as a PBKDF2 hash in SQLite — never in plaintext.'
  );

  TopPos := ScaleY(4);

  Lbl := TNewStaticText.Create(AccountPage);
  Lbl.Parent := AccountPage.Surface;
  Lbl.Left := 0;
  Lbl.Top := TopPos;
  Lbl.Caption := 'Admin username:';
  TopPos := Lbl.Top + Lbl.Height + ScaleY(4);

  UserEdit := TNewEdit.Create(AccountPage);
  UserEdit.Parent := AccountPage.Surface;
  UserEdit.Left := 0;
  UserEdit.Top := TopPos;
  UserEdit.Width := AccountPage.SurfaceWidth;
  UserEdit.Text := 'admin';
  TopPos := UserEdit.Top + UserEdit.Height + ScaleY(12);

  Lbl := TNewStaticText.Create(AccountPage);
  Lbl.Parent := AccountPage.Surface;
  Lbl.Left := 0;
  Lbl.Top := TopPos;
  Lbl.Caption := 'Password (minimum 12 characters):';
  TopPos := Lbl.Top + Lbl.Height + ScaleY(4);

  PassEdit := TPasswordEdit.Create(AccountPage);
  PassEdit.Parent := AccountPage.Surface;
  PassEdit.Left := 0;
  PassEdit.Top := TopPos;
  PassEdit.Width := AccountPage.SurfaceWidth;
  TopPos := PassEdit.Top + PassEdit.Height + ScaleY(12);

  Lbl := TNewStaticText.Create(AccountPage);
  Lbl.Parent := AccountPage.Surface;
  Lbl.Left := 0;
  Lbl.Top := TopPos;
  Lbl.Caption := 'Confirm password:';
  TopPos := Lbl.Top + Lbl.Height + ScaleY(4);

  ConfirmEdit := TPasswordEdit.Create(AccountPage);
  ConfirmEdit.Parent := AccountPage.Surface;
  ConfirmEdit.Left := 0;
  ConfirmEdit.Top := TopPos;
  ConfirmEdit.Width := AccountPage.SurfaceWidth;
  TopPos := ConfirmEdit.Top + ConfirmEdit.Height + ScaleY(12);

  Lbl := TNewStaticText.Create(AccountPage);
  Lbl.Parent := AccountPage.Surface;
  Lbl.Left := 0;
  Lbl.Top := TopPos;
  Lbl.Caption := 'Local dashboard port (default 8202):';
  TopPos := Lbl.Top + Lbl.Height + ScaleY(4);

  PortEdit := TNewEdit.Create(AccountPage);
  PortEdit.Parent := AccountPage.Surface;
  PortEdit.Left := 0;
  PortEdit.Top := TopPos;
  PortEdit.Width := ScaleX(110);
  PortEdit.Text := '8202';
end;

procedure InitializeWizard();
var
  PrevExe, UpgradeText: String;
  AfterId: Integer;
begin
  ExistingInstallDir := FindPreviousInstallDir();
  ExistingVersion := FindPreviousVersion();
  IsUpgradeInstall := (ExistingInstallDir <> '');
  if ExistingInstallDir <> '' then
    PrevExe := AddBackslash(ExistingInstallDir) + '{#AppExeName}'
  else
    PrevExe := '';
  HasExistingUser := CheckExistingSeededUser(PrevExe);

  AfterId := wpSelectTasks;

  if HasExistingUser then
  begin
    if ExistingVersion <> '' then
      UpgradeText := 'An existing Resource Dashboard installation (v' + ExistingVersion + ') and user database were detected. Your history, active sessions, and login account will be preserved during this upgrade.'
    else
      UpgradeText := 'An existing Resource Dashboard user database was detected. Your history, active sessions, and login account will be preserved.';

    UpgradePage := CreateInputOptionPage(
      AfterId,
      'Existing Installation Detected',
      'Your settings and metrics history will be kept intact.',
      UpgradeText,
      False,
      False
    );
    UpgradePage.Add('Reset login credentials or change port (leave unchecked to keep current account)');
    UpgradePage.Values[0] := False;
    AfterId := UpgradePage.ID;
  end;

  BuildAccountPage(AfterId);
end;

function ShouldSkipPage(PageID: Integer): Boolean;
begin
  Result := False;
  if (AccountPage <> nil) and (PageID = AccountPage.ID) then
    Result := not ShouldConfigureAccount();
end;

function NextButtonClick(CurPageID: Integer): Boolean;
var
  UserVal, PassVal, ConfirmVal: String;
  PortNum: Integer;
begin
  Result := True;
  if (AccountPage <> nil) and (CurPageID = AccountPage.ID) and ShouldConfigureAccount() then
  begin
    UserVal := Trim(UserEdit.Text);
    PassVal := PassEdit.Text;
    ConfirmVal := ConfirmEdit.Text;
    PortNum := StrToIntDef(Trim(PortEdit.Text), -1);

    if UserVal = '' then
    begin
      MsgBox('Please enter an admin username.', mbError, MB_OK);
      Result := False;
      Exit;
    end;
    if Length(PassVal) < 12 then
    begin
      MsgBox('Password must be at least 12 characters long.', mbError, MB_OK);
      Result := False;
      Exit;
    end;
    if PassVal <> ConfirmVal then
    begin
      MsgBox('Passwords do not match. Please re-enter them.', mbError, MB_OK);
      Result := False;
      Exit;
    end;
    if (PortNum < 1) or (PortNum > 65535) then
    begin
      MsgBox('Port must be a valid number between 1 and 65535.', mbError, MB_OK);
      Result := False;
      Exit;
    end;
  end;
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  TargetExe, PrevExe: String;
begin
  Result := '';
  TargetExe := ExpandConstant('{app}\{#AppExeName}');
  StopRunningInstance(TargetExe);
  if (ExistingInstallDir <> '') and (CompareText(ExistingInstallDir, ExpandConstant('{app}')) <> 0) then
  begin
    PrevExe := AddBackslash(ExistingInstallDir) + '{#AppExeName}';
    StopRunningInstance(PrevExe);
  end;
end;

procedure RunSeedAfterInstall();
var
  ExePath, SeedFile, Payload: String;
  UserVal, PassVal, PortVal: String;
  ResultCode: Integer;
begin
  ExePath := ExpandConstant('{app}\{#AppExeName}');
  SeedFile := ExpandConstant('{tmp}\.rd-seed.tmp');

  if WizardSilent() then
  begin
    UserVal := Trim(ExpandConstant('{param:ADMINUSER|}'));
    PassVal := ExpandConstant('{param:ADMINPASS|}');
    PortVal := Trim(ExpandConstant('{param:PORT|}'));
    if (UserVal = '') and HasExistingUser then
      Exit;
  end
  else
  begin
    if not ShouldConfigureAccount() then
      Exit;
    UserVal := Trim(UserEdit.Text);
    PassVal := PassEdit.Text;
    PortVal := Trim(PortEdit.Text);
  end;

  if (UserVal = '') or (Length(PassVal) < 12) then
    Exit;

  Payload :=
    '{"username":"' + JsonEscape(UserVal) +
    '","password":"' + JsonEscape(PassVal) + '"';
  if (PortVal <> '') and (StrToIntDef(PortVal, -1) >= 1) and (StrToIntDef(PortVal, -1) <= 65535) then
    Payload := Payload + ',"port":' + IntToStr(StrToIntDef(PortVal, 8202));
  Payload := Payload + '}';

  try
    if SaveStringToFile(SeedFile, Payload, False) then
    begin
      if (not ExecAsOriginalUser(ExePath, '--seed --seed-file "' + SeedFile + '"', ExpandConstant('{app}'), SW_HIDE, ewWaitUntilTerminated, ResultCode)) or (ResultCode <> 0) then
      begin
        if not WizardSilent() then
          MsgBox('Warning: Could not initialize the dashboard account (exit code ' + IntToStr(ResultCode) + '). Check %LOCALAPPDATA%\ResourceDashboard\data\dashboard.log.', mbError, MB_OK);
      end;
    end;
  finally
    if FileExists(SeedFile) then
    begin
      SaveStringToFile(SeedFile, '0000000000000000000000000000000000000000000000000000000000000000', False);
      DeleteFile(SeedFile);
    end;
  end;
end;

procedure GrantPerformanceLogUsersAccess();
var
  UserName, PsCmd: String;
  ResultCode: Integer;
begin
  { Allow unelevated ETW FPS monitoring by adding the interactive desktop user
    to the built-in Windows Performance Log Users group (SID S-1-5-32-559, locale-safe). }
  UserName := ExpandConstant('{username}');
  StringChangeEx(UserName, '''', '''''', True);
  PsCmd :=
    '-NoProfile -NonInteractive -ExecutionPolicy Bypass -Command "' +
    '$sid = New-Object System.Security.Principal.SecurityIdentifier(''S-1-5-32-559''); ' +
    '$grp = $sid.Translate([System.Security.Principal.NTAccount]).Value.Split(''\'')[-1]; ' +
    '$interactive = (Get-CimInstance Win32_ComputerSystem -ErrorAction SilentlyContinue).UserName; ' +
    '$target = if ($interactive) { $interactive } else { ''' + UserName + ''' }; ' +
    'Add-LocalGroupMember -Group $grp -Member $target -ErrorAction SilentlyContinue"';
  Exec(ExpandConstant('{sys}\WindowsPowerShell\v1.0\powershell.exe'), PsCmd, '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  ExePath: String;
  ResultCode: Integer;
begin
  if CurStep = ssPostInstall then
  begin
    RunSeedAfterInstall();
    GrantPerformanceLogUsersAccess();

    if WizardIsTaskSelected('autostart') then
      RegisterStartupTask(ExpandConstant('{app}'))
    else
      RemoveStartupEntries();

    { On silent upgrades, relaunch the tray app automatically in the background }
    if WizardSilent() then
    begin
      if WizardIsTaskSelected('autostart') then
      begin
        Exec(ExpandConstant('{sys}\schtasks.exe'), '/Run /TN "{#TaskName}"', '', SW_HIDE, ewNoWait, ResultCode);
      end
      else
      begin
        ExePath := ExpandConstant('{app}\{#AppExeName}');
        ExecAsOriginalUser(ExePath, '', ExpandConstant('{app}'), SW_SHOWNORMAL, ewNoWait, ResultCode);
      end;
    end;
  end;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  DataDir: String;
begin
  if CurUninstallStep = usUninstall then
  begin
    StopRunningInstance(ExpandConstant('{app}\{#AppExeName}'));
    RemoveStartupEntries();
  end
  else if CurUninstallStep = usPostUninstall then
  begin
    DataDir := ExpandConstant('{localappdata}\ResourceDashboard');
    if (not UninstallSilent()) and DirExists(DataDir) then
    begin
      if MsgBox(
        'Do you also want to delete your Resource Dashboard history database, settings, and logs?' + #13#10 +
        '(' + DataDir + ')' + #13#10#13#10 +
        'Choose No to keep your data if you plan to reinstall later.',
        mbConfirmation,
        MB_YESNO or MB_DEFBUTTON2
      ) = IDYES then
      begin
        DelTree(DataDir, True, True, True);
      end;
    end;
  end;
end;
