; Asya Drive's installer for Windows (Inno Setup, inno.txt). build.sh compiles it:
;
;   ISCC /DVersion=<x.y.z or x.y.z-dev> /DNumbers=<x.y.z> /DBundle=<the folder to install> /O<where to> asya-drive.iss
;
; For one user, without administrator rights: into %LOCALAPPDATA%\Programs\Asya Drive and nowhere else, so what is in that folder is
; ours alone; an update builds it anew and puts the old one back when that fails. Accounts and settings are in
; %LOCALAPPDATA%\Asya Drive, which only /REMOVEDATA or the user's word removes.
; The reasons are in docs/ARCHITECTURE.md §9.
;
; Options beside Inno Setup's own:
;   Setup          none
;   unins000.exe   /REMOVEDATA     also removes accounts, settings and saved sign-ins (also asked, with "No" ready)
;                  /REMOVEANYWAY   goes on when the synced folders could not be given back to Windows

#define Name "Asya Drive"
#define Id "io.github.dogusp.AsyaDrive"
#define Site "https://github.com/dogusp/asya-drive"

[Setup]
AppId={#Id}
AppName={#Name}
AppVersion={#Version}
AppVerName={#Name} {#Version}
AppPublisher=dogusp
AppPublisherURL={#Site}
AppSupportURL={#Site}/issues
AppUpdatesURL={#Site}/releases
VersionInfoVersion={#Numbers}.0
PrivilegesRequired=lowest
SetupArchitecture=x64
ArchitecturesAllowed=x64compatible
; Qt 6.12: Windows 10, version 1809.
MinVersion=10.0.17763
DefaultDirName={userpf}\{#Name}
DisableDirPage=yes
DisableProgramGroupPage=yes
UninstallDisplayName={#Name}
UninstallDisplayIcon={app}\asya-drive.exe
SetupIconFile=asya-drive.ico
OutputBaseFilename=asya-drive-{#Version}-x86_64-setup
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern dynamic
; PrepareToInstall ends what runs itself, before anything is changed: so nobody can choose to leave it running.
CloseApplications=no
RestartApplications=no
AllowCancelDuringInstall=no
; Whatever Setup starts inherits this protection of its own (https://jrsoftware.org/ishelp/topic_setup_redirectionguard.htm), the
; service with it. That could then open no folder that is reached through a junction which the user made without being an
; administrator: a sync folder on another disk, a profile that was moved. We write where only this user can, so there is nothing to protect.
RedirectionGuard=no
; One at a time, for this user. The uninstaller holds the same name (InitializeUninstall).
SetupMutex=Global\{#Id}.Setup.{username}
TimeStampsInUTC=yes

[Files]
; In this order: first the list, which says whose the rest is when this is cut off, and last the programs, so that none starts
; before everything it needs is there. The service, which starts by itself at login, comes at the very end.
Source: "{#Bundle}\asya-drive.files"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Bundle}\*"; DestDir: "{app}"; Excludes: "\asya-drive.files,\asya-drive.exe,\asya-drive-cli.exe,\asya-drived.exe"; Flags: ignoreversion recursesubdirs createallsubdirs
Source: "{#Bundle}\asya-drive-cli.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Bundle}\asya-drive.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Bundle}\asya-drived.exe"; DestDir: "{app}"; Flags: ignoreversion
#ifdef FailsHalfWay
; For test.sh alone: everything is copied, and then a file isn't there.
Source: "{tmp}\not there"; DestDir: "{app}"; Flags: external
#endif

[Icons]
; With the id Windows knows our notifications by.
Name: "{userprograms}\{#Name}"; Filename: "{app}\asya-drive.exe"; AppUserModelID: "{#Id}"; Comment: "Keeps your cloud drives in folders on this computer"

[Registry]
; The name and the picture of our notifications (crates/desktop/src/windows/notifications.rs).
Root: HKCU; Subkey: "Software\Classes\AppUserModelId\{#Id}"; ValueType: string; ValueName: "DisplayName"; ValueData: "{#Name}"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\AppUserModelId\{#Id}"; ValueType: string; ValueName: "IconUri"; ValueData: "{app}\asya-drive.png"

[Run]
; Not the service: that is started when the version before doesn't count any more (CurStepChanged), which comes after this section.
Filename: "{app}\asya-drive.exe"; WorkingDir: "{sys}"; Description: "Start {#Name}"; Flags: nowait postinstall skipifsilent; Check: IsAsUsual

[Code]
const
  UninstallKey = 'Software\Microsoft\Windows\CurrentVersion\Uninstall\{#Id}_is1';
  RunKey = 'Software\Microsoft\Windows\CurrentVersion\Run';
  { Where the Task Manager keeps what the user switched off (crates/desktop/src/windows/autostart.rs). }
  ApprovedKey = 'Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run';
  { In the folder with the accounts: the service started at login when Asya Drive was removed. The next installation turns it on again. }
  LoginFile = 'start-at-login';
  { Where Explorer finds our folders' name and icon (crates/cloud-files/src/windows/explorer.rs). }
  FoldersKey = 'Software\Microsoft\Windows\CurrentVersion\Explorer\SyncRootManager';
  { What the names of our entries in the Credential Manager begin with (crates/secrets/src/vault/parts.rs). }
  Secrets = '{#Id}/';
  { asya-drive-cli before-removal (docs/ARCHITECTURE.md §9). }
  Done = 0;
  OnlineOnly = 7;
  StillRuns = 8; { The folders are ordinary ones, but the service doesn't end. }
  { Written by build.sh: every file of the package by its path in it. }
  ListName = 'asya-drive.files';
  IsALink = $400; { FILE_ATTRIBUTE_REPARSE_POINT }
  { What the programs of the version before are called meanwhile, so that nothing starts them where they don't belong. }
  Aside = '.aside';
  { A folder ".before1" to ".before9" with this in it is the version that counts, as the new one isn't there yet. }
  Counts = 'asya-drived.exe.aside';
  { Held while something is changed. Setup looks for its own name (SetupMutex) before it takes it, so two could take it at once. }
  Changing = 'Global\{#Id}.Changing.{username}';

var
  { Whether the service ran before. }
  Ran: Boolean;
  { How often asya-drive-cli was asked. }
  Questions: Integer;
  { Setup: whether the version before is out of the way, and where, and whether the new one is there. }
  IsMoved, IsInstalled: Boolean;
  Before: String;
  { Whether no other Setup and no uninstaller can change anything now. }
  IsAlone: Boolean;
  { The uninstaller: what the user was told and said, and whether the programs may go. }
  Named: String;
  DataGoes, GoesAnyway, IsRemoved, HasBegun: Boolean;

function GetCurrentProcess: THandle;
  external 'GetCurrentProcess@kernel32.dll stdcall';
function CloseHandle(Item: THandle): BOOL;
  external 'CloseHandle@kernel32.dll stdcall';
function OpenProcessToken(Process: THandle; Access: DWORD; var Token: THandle): BOOL;
  external 'OpenProcessToken@advapi32.dll stdcall';
function GetTokenInformation(Token: THandle; What: Integer; var Answer: DWORD; Size: DWORD; var Needed: DWORD): BOOL;
  external 'GetTokenInformation@advapi32.dll stdcall';

function CreateMutexW(Rights: NativeInt; Owned: BOOL; Name: String): THandle;
  external 'CreateMutexW@kernel32.dll stdcall';

{ ---- Both ---- }

{ Whether this is the only one that changes anything, from now on. }
function StaysAlone: Boolean;
var
  Held: THandle;
begin
  if not IsAlone then
  begin
    Held := CreateMutexW(0, False, ExpandConstant(Changing));
    { 183: ERROR_ALREADY_EXISTS. The handle is held until this program ends. }
    IsAlone := (Held <> 0) and (DLLGetLastError <> 183);
    if (Held <> 0) and not IsAlone then
      CloseHandle(Held);
  end;
  Result := IsAlone;
end;

{ Whether somebody chose "Run as administrator": this program then has rights that the user's others don't. Where all of them have
  those, as with the control of user accounts turned off, it is as usual. }
function IsElevated: Boolean;
var
  Token: THandle;
  Kind, Needed: DWORD;
begin
  Result := False;
  { 8: TOKEN_QUERY; 18: TokenElevationType, of which 2 is TokenElevationTypeFull. }
  if not OpenProcessToken(GetCurrentProcess, 8, Token) then
    Exit;
  Kind := 0;
  if GetTokenInformation(Token, 18, Kind, 4, Needed) then
    Result := Kind = 2;
  CloseHandle(Token);
end;

function IsAsUsual: Boolean;
begin
  Result := not IsElevated;
end;

{ The programs' folder. }
function Place: String;
begin
  Result := RemoveBackslashUnlessRoot(ExpandConstant('{app}'));
end;

function InPlace(Name: String): String;
begin
  Result := Place + '\' + Name;
end;

{ Windows lets nobody write to a program that runs. }
function Runs(Program_: String): Boolean;
var
  File_: TFileStream;
begin
  Result := False;
  if not FileExists(Program_) then
    Exit;
  try
    File_ := TFileStream.Create(Program_, fmOpenReadWrite);
    File_.Free;
  except
    Result := True;
  end;
end;

{ What a program wrote into this file; another one may have it open still. }
function Written(Name: String): String;
var
  Content: AnsiString;
begin
  Result := '';
  if LoadStringFromLockedFile(Name, Content) then
    Result := Utf8Decode(Content);
end;

{ Runs asya-drive-cli and gives its exit status, what it printed and what it complained of. It writes into files, not into a pipe: the
  service it may start would hold the pipe open, and this program would wait for its end. }
function Ask(Params: String; var Printed, Complaint: String): Integer;
var
  Program_, Answer, Trouble: String;
begin
  Printed := '';
  Complaint := '';
  Program_ := InPlace('asya-drive-cli.exe');
  { New files for each question: a service that this one starts could hold them open. }
  Questions := Questions + 1;
  Answer := ExpandConstant('{tmp}\answer') + IntToStr(Questions) + '.txt';
  Trouble := ExpandConstant('{tmp}\trouble') + IntToStr(Questions) + '.txt';
  { 3: as when the service can't be reached. }
  if not FileExists(Program_) or not Exec(ExpandConstant('{cmd}'),
    '/d /s /c ""' + Program_ + '" ' + Params + ' > "' + Answer + '" 2> "' + Trouble + '""',
    '', SW_HIDE, ewWaitUntilTerminated, Result) then
    Result := 3;
  Printed := Written(Answer);
  Complaint := Written(Trouble);
  Log('asya-drive-cli ' + Params + ': ' + IntToStr(Result) + ' ' + Complaint);
end;

{ So that taskkill never ends another user's, whose programs have the same names. }
function OfThisUser: String;
begin
  Result := ' /fi "USERNAME eq ' + GetEnv('USERDOMAIN') + '\' + GetEnv('USERNAME') + '"';
end;

{ Asks the window to close, as a click on its button does. The service is not told by this. }
procedure CloseWindow;
var
  Code, Count: Integer;
begin
  if not Runs(InPlace('asya-drive.exe')) then
    Exit;
  Exec(ExpandConstant('{sys}\taskkill.exe'), '/im asya-drive.exe' + OfThisUser, '', SW_HIDE, ewWaitUntilTerminated, Code);
  for Count := 1 to 100 do
  begin
    if not Runs(InPlace('asya-drive.exe')) then
      Exit;
    Sleep(100);
  end;
end;

{ Starts the service again, as a login does. It never gets rights that the user's other programs don't have. }
procedure StartService;
var
  Code: Integer;
begin
  if FileExists(InPlace('asya-drived.exe')) and not Runs(InPlace('asya-drived.exe')) and not IsElevated then
    Exec(InPlace('asya-drived.exe'), '', ExpandConstant('{sys}'), SW_HIDE, ewNoWait, Code);
end;

function AnyRuns: Boolean;
begin
  Result := Runs(InPlace('asya-drived.exe')) or Runs(InPlace('asya-drive.exe')) or Runs(InPlace('asya-drive-cli.exe'));
end;

{ Waits until none of the programs runs. }
function HaveEnded(Seconds: Integer): Boolean;
var
  Count: Integer;
begin
  for Count := 1 to Seconds * 10 do
  begin
    Result := not AnyRuns;
    if Result then
      Exit;
    Sleep(100);
  end;
end;

{ Renames a folder. A virus scanner can have something in it for a moment. }
function Moves(From, Into: String): Boolean;
var
  Count: Integer;
begin
  for Count := 1 to 20 do
  begin
    Result := RenameFile(From, Into);
    if Result then
      Exit;
    Sleep(500);
  end;
end;

{ Ends the programs: the window as a click on its button does, the service as "Quit" does. One that doesn't answer is ended by force,
  which the sync is made for. }
function EndPrograms: Boolean;
var
  Printed, Complaint: String;
  Code: Integer;
begin
  { The window first: it would start the service again. }
  CloseWindow;
  if Runs(InPlace('asya-drived.exe')) then
    Ask('quit', Printed, Complaint);
  Result := HaveEnded(30);
  if Result then
    Exit;
  Log('Ended by force.');
  Exec(ExpandConstant('{sys}\taskkill.exe'), '/f /im asya-drive.exe /im asya-drived.exe /im asya-drive-cli.exe' + OfThisUser, '', SW_HIDE,
    ewWaitUntilTerminated, Code);
  Result := HaveEnded(10);
end;

{ Whether nothing is in the folder but, perhaps, a file of that name. }
function IsEmptyBut(Folder, Name: String): Boolean;
var
  Found: TFindRec;
begin
  Result := not FileExists(Folder);
  if FindFirst(Folder + '\*', Found) then
  try
    repeat
      if (Found.Name <> '.') and (Found.Name <> '..') and (CompareText(Found.Name, Name) <> 0) then
        Result := False;
    until not FindNext(Found);
  finally
    FindClose(Found);
  end;
end;

{ ---- The version before: PrepareToInstall says how it goes ---- }

function ProgramNumber(Number: Integer): String;
begin
  case Number of
    1: Result := 'asya-drive.exe';
    2: Result := 'asya-drive-cli.exe';
  else
    Result := 'asya-drived.exe';
  end;
end;

{ Takes the programs their names. The service, which says that this folder counts, comes last, and first when they get them back. }
function TakesNames: Boolean;
var
  Number: Integer;
begin
  Result := True;
  for Number := 1 to 3 do
    if FileExists(InPlace(ProgramNumber(Number))) and
      not RenameFile(InPlace(ProgramNumber(Number)), InPlace(ProgramNumber(Number)) + Aside) then
      Result := False;
end;

procedure GiveNamesBack;
var
  Number: Integer;
begin
  for Number := 3 downto 1 do
    if FileExists(InPlace(ProgramNumber(Number)) + Aside) and not FileExists(InPlace(ProgramNumber(Number))) then
      RenameFile(InPlace(ProgramNumber(Number)) + Aside, InPlace(ProgramNumber(Number)));
end;

function BeforeNumber(Number: Integer): String;
begin
  Result := Place + '.before' + IntToStr(Number);
end;

{ A name that is free: a folder that somebody keeps from being deleted must not be in the way. Empty when there is none. }
function FreeBefore: String;
var
  Number: Integer;
begin
  Result := '';
  for Number := 9 downto 1 do
    if not DirExists(BeforeNumber(Number)) and not FileExists(BeforeNumber(Number)) then
      Result := BeforeNumber(Number);
end;

{ The folder that counts instead of the programs' own. Empty when there is none. }
function BeforeThatCounts: String;
var
  Number: Integer;
begin
  Result := '';
  for Number := 9 downto 1 do
    if FileExists(BeforeNumber(Number) + '\' + Counts) then
      Result := BeforeNumber(Number);
end;

{ From now on the programs' own folder counts: one file goes, and with it all doubt. }
procedure Retire(Root: String);
var
  Count: Integer;
begin
  for Count := 1 to 20 do
  begin
    if not FileExists(Root + '\' + Counts) or DeleteFile(Root + '\' + Counts) then
      Exit;
    Sleep(500);
  end;
  Log('It still counts, until the next Setup: ' + Root);
end;

{ Whether a version was installed to its end. Inno Setup makes unins000.dat empty before it copies, fills it as the last thing it does, and
  writes these words into it last (7.1.1: Setup.Install.pas, PerformInstall; Setup.UninstallLog.pas, TUninstallLog.Save). }
function IsComplete: Boolean;
var
  Content: AnsiString;
begin
  Result := FileExists(InPlace('asya-drived.exe')) and FileExists(InPlace('unins000.exe')) and
    LoadStringFromFile(InPlace('unins000.dat'), Content) and (Pos('Inno Setup Uninstall Log', Content) = 1);
end;

procedure AddNames(Names: TStringList; ListsPath: String);
var
  More: TStringList;
  Number: Integer;
begin
  if not FileExists(ListsPath) then
    Exit;
  More := TStringList.Create;
  try
    More.LoadFromFile(ListsPath);
    for Number := 0 to More.Count - 1 do
      if More.Strings[Number] <> '' then
        Names.Add(More.Strings[Number]);
  finally
    More.Free;
  end;
end;

{ Whether a file, given by its path in the folder of the programs, came from us or from Inno Setup. }
function IsOurs(Name: String; Names: TStringList): Boolean;
var
  Own: String;
begin
  Own := Lowercase(ExtractFileName(Name));
  Result := (Names.IndexOf(Name) >= 0) or (CompareText(Name, ListName) = 0) or (Pos('unins0', Lowercase(Name)) = 1) or
    { One that was being copied when the computer went off. }
    ((Pos('is-', Own) = 1) and (ExtractFileExt(Own) = '.tmp'));
  if not Result and (ExtractFileExt(Own) = Aside) then
    Result := Names.IndexOf(Copy(Name, 1, Length(Name) - Length(Aside))) >= 0;
end;

function HoldsOnlyOurs(Root, Below: String; Names: TStringList): Boolean;
var
  Found: TFindRec;
begin
  Result := True;
  if not FindFirst(Root + '\' + Below + '*', Found) then
    Exit;
  try
    repeat
      if (Found.Name = '.') or (Found.Name = '..') then
        Continue;
      if (Found.Attributes and FILE_ATTRIBUTE_DIRECTORY) = 0 then
      begin
        if not IsOurs(Below + Found.Name, Names) then
          Result := False;
      end
      else if ((Found.Attributes and IsALink) <> 0) or not HoldsOnlyOurs(Root, Below + Found.Name + '\', Names) then
        Result := False;
    until not Result or not FindNext(Found);
  finally
    FindClose(Found);
  end;
end;

{ Deletes what is ours in Root. What somebody else put there stays, or goes back into the folder of the programs. }
procedure Sweep(Root, Below: String; Names: TStringList; RestGoesBack: Boolean);
var
  Found: TFindRec;
  Name: String;
begin
  if not FindFirst(Root + '\' + Below + '*', Found) then
    Exit;
  try
    repeat
      Name := Below + Found.Name;
      if (Found.Name = '.') or (Found.Name = '..') or (CompareText(Name, ListName) = 0) then
        Continue;
      if (Found.Attributes and FILE_ATTRIBUTE_DIRECTORY) <> 0 then
      begin
        { Never through a link to another folder. }
        if (Found.Attributes and IsALink) = 0 then
          Sweep(Root, Name + '\', Names, RestGoesBack);
      end
      else if IsOurs(Name, Names) then
        DeleteFile(Root + '\' + Name)
      else if RestGoesBack and not FileExists(InPlace(Name)) and ForceDirectories(ExtractFileDir(InPlace(Name))) then
        RenameFile(Root + '\' + Name, InPlace(Name));
    until not FindNext(Found);
  finally
    FindClose(Found);
  end;
  { Only when it is empty. }
  if Below <> '' then
    RemoveDir(Root + '\' + Below);
end;

{ Deletes a folder of the programs that doesn't count, as far as it is ours. What is in use stays for the next time. }
procedure SweepFolder(Root: String);
var
  Names: TStringList;
  IsWhole: Boolean;
begin
  if not DirExists(Root) or FileExists(Root + '\' + Counts) then
    Exit;
  Names := TStringList.Create;
  try
    Names.Sorted := True;
    AddNames(Names, Root + '\' + ListName);
    { It names itself. One that was cut off doesn't say what is somebody else's. }
    IsWhole := Names.IndexOf(ListName) >= 0;
    if not IsWhole then
    begin
      AddNames(Names, ExpandConstant('{tmp}\') + ListName);
      AddNames(Names, InPlace(ListName));
    end;
    Sweep(Root, '', Names, IsWhole and DirExists(Place));
  finally
    Names.Free;
  end;
  { Last, and not while something is left that the next time needs it for. }
  if IsEmptyBut(Root, ListName) then
    DeleteFile(Root + '\' + ListName);
  if not RemoveDir(Root) then
    Log('Left behind: ' + Root);
end;

procedure SweepBefores;
var
  Number: Integer;
begin
  for Number := 1 to 9 do
    SweepFolder(BeforeNumber(Number));
end;

{ ---- Setup ---- }

{ Takes the number in front off "1.2.3-dev", with the point or the hyphen after it. }
function TakeNumber(var Version: String): Integer;
var
  Count: Integer;
begin
  Count := 0;
  while (Count < Length(Version)) and (Version[Count + 1] >= '0') and (Version[Count + 1] <= '9') do
    Count := Count + 1;
  Result := StrToIntDef(Copy(Version, 1, Count), 0);
  { A hyphen stays: it says that what follows comes before the release. }
  if (Count < Length(Version)) and (Version[Count + 1] = '.') then
    Count := Count + 1;
  Delete(Version, 1, Count);
end;

{ Whether One is newer than Other. Two versions before the same release count as the same. }
function IsNewer(One, Other: String): Boolean;
var
  Number, A, B: Integer;
begin
  Result := False;
  for Number := 1 to 3 do
  begin
    A := TakeNumber(One);
    B := TakeNumber(Other);
    if A <> B then
    begin
      Result := A > B;
      Exit;
    end;
  end;
  Result := (One = '') and (Other <> '');
end;

function InitializeSetup: Boolean;
var
  There: String;
begin
  Result := True;
  if RegQueryStringValue(HKCU, UninstallKey, 'DisplayVersion', There) and IsNewer(There, '{#Version}') then
  begin
    { An older version can't read what a newer one wrote about the files. }
    Log('Refused: ' + There + ' is installed.');
    SuppressibleMsgBox('Asya Drive ' + There + ' is installed, which is newer than this one ({#Version}).' + #13#10 + #13#10 +
      'An older version can''t go over a newer one. Nothing was changed.', mbError, MB_OK, IDOK);
    Result := False;
  end;
end;

{ Clears the folder of a first installation that was cut off: our list is there, and nothing that isn't ours. }
procedure ClearFirstTry;
var
  Names: TStringList;
begin
  if not FileExists(InPlace(ListName)) then
    Exit;
  Names := TStringList.Create;
  try
    Names.Sorted := True;
    AddNames(Names, InPlace(ListName));
    AddNames(Names, ExpandConstant('{tmp}\') + ListName);
    if not HoldsOnlyOurs(Place, '', Names) then
      Exit;
    Log('The first installation was cut off.');
    Sweep(Place, '', Names, False);
  finally
    Names.Free;
  end;
  if IsEmptyBut(Place, ListName) then
    DeleteFile(InPlace(ListName));
end;

{ Brings back what counts when the last update was cut off. The half of the new one gets a name that doesn't count. }
function PutsRight(Counting: String): Boolean;
begin
  Result := EndPrograms and (not DirExists(Place) or Moves(Place, FreeBefore)) and Moves(Counting, Place);
  if Result then
    GiveNamesBack;
end;

{ The version before is moved away whole, which works only when nothing of it is in use, and the new one gets an empty folder. So
  there is never half of one beside half of the other, and what was moved can come back:
    1. The programs lose their names. From here to 4 none can be started.
    2. The folder is renamed to ".before1", or the next number that is free. It has the file Counts now, and so it counts.
    3. The new version is copied, its programs last.
    4. The file Counts is deleted: the new version counts. The rest of ".before1" is only to be cleared away.
  When 3 fails, and when the computer goes off before 4, 2 and 1 are undone; but a new version that is complete stays.
  Also without a window: then the words are in the log, and Setup ends with 7 or 8. }
function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  Counting: String;
begin
  Result := '';
  if CompareText(Place, ExpandConstant('{userpf}\{#Name}')) <> 0 then
  begin
    Result := 'Asya Drive is installed in ' + ExpandConstant('{userpf}\{#Name}') + ' only.';
    Exit;
  end;
  if not StaysAlone then
  begin
    Result := 'Asya Drive is being installed or removed already. Wait for that to end, then start this again.';
    Exit;
  end;
  if IsElevated then
    Log('Started as administrator.');
  ExtractTemporaryFile(ListName);
  Ran := Ran or Runs(InPlace('asya-drived.exe'));

  Counting := BeforeThatCounts;
  if (Counting <> '') and IsComplete then
  begin
    Log('The last update was cut off when it was complete.');
    Retire(Counting);
    { Never two that count: nobody could tell then which one comes back. }
    if BeforeThatCounts <> '' then
    begin
      Result := 'Another program is using ' + Counting + '. Restart the computer, then start this again. Nothing was changed.';
      Exit;
    end;
  end
  else if Counting <> '' then
  begin
    Log('The last update was cut off: the version before comes back first.');
    if not PutsRight(Counting) then
    begin
      Result := 'The last update was cut off, and what it left in ' + Place + ' is in use. Restart the computer, then start this again.';
      Exit;
    end;
  end;
  GiveNamesBack;
  SweepBefores;

  { Windows knows it, or it is whole: the entry can be lost, as with a registry that was put back. }
  if not RegKeyExists(HKCU, UninstallKey) and not (FileExists(InPlace(ListName)) and FileExists(InPlace('asya-drived.exe'))) then
  begin
    ClearFirstTry;
    if not IsEmptyBut(Place, '') then
    begin
      Result := 'There are files in ' + Place + ', and Windows doesn''t know Asya Drive to be installed there. ' +
        'Move that folder away, then start this again.';
      Exit;
    end;
  end;
  if IsEmptyBut(Place, '') then
  begin
    { Setup makes it again. The uninstaller only removes a folder that Setup made. }
    RemoveDir(Place);
    Exit;
  end;

  if not EndPrograms then
  begin
    Result := 'Asya Drive is still running. Restart the computer, then start this again. Nothing was changed.';
    Exit;
  end;
  Before := FreeBefore;
  if Before = '' then
  begin
    Result := 'Delete the folders ' + BeforeNumber(1) + ' to ' + BeforeNumber(9) + ', then start this again. Nothing was changed.';
    Exit;
  end;
  IsMoved := TakesNames and Moves(Place, Before);
  if not IsMoved then
  begin
    GiveNamesBack;
    Result := 'Another program is using ' + Place + '. Close windows that show this folder, then start this again. Nothing was changed.';
  end;
end;

{ What the uninstaller kept of starting at login. Only for a first installation: over a version that is there, the user has decided
  since. It is used up either way. }
procedure TakeLoginBack;
var
  Kept: String;
begin
  Kept := ExpandConstant('{localappdata}\{#Name}\') + LoginFile;
  if not FileExists(Kept) then
    Exit;
  { First: one that stays would turn it on again after the user turned it off. }
  if not DeleteFile(Kept) then
    Log('Starting at login stays off: ' + Kept + ' could not be deleted.')
  else if not IsMoved then
    RegWriteStringValue(HKCU, RunKey, '{#Name}', '"' + InPlace('asya-drived.exe') + '"');
end;

procedure CurStepChanged(Step: TSetupStep);
begin
  if Step = ssPostInstall then
  begin
    IsInstalled := True;
    if IsMoved then
      Retire(Before);
    SweepBefores;
    { It is there when the user wants the service to start at login, and has to name this place. }
    if RegValueExists(HKCU, RunKey, '{#Name}') then
      RegWriteStringValue(HKCU, RunKey, '{#Name}', '"' + InPlace('asya-drived.exe') + '"');
    TakeLoginBack;
    { Now, and not before: this version may change its databases so that the one before can't read them. }
    if Ran then
      StartService;
  end
  else if (Step = ssDone) and Ran and IsElevated then
    SuppressibleMsgBox('Asya Drive is updated. Setup ran as administrator, which Asya Drive should not: open Asya Drive yourself, and it ' +
      'goes on syncing.', mbInformation, MB_OK, IDOK);
end;

{ A Setup that was given up or failed leaves everything as it found it. }
procedure DeinitializeSetup;
begin
  if IsInstalled or not (IsMoved or Ran) then
    Exit;
  if IsMoved then
  begin
    if not DirExists(Before) or not PutsRight(Before) then
    begin
      SuppressibleMsgBox('Asya Drive could not be updated, and the version before is still in ' + Before + '. Start Setup again: it ' +
        'puts that right first.', mbError, MB_OK, IDOK);
      Exit;
    end;
    SweepBefores;
  end;
  if Ran then
    StartService;
end;

{ ---- The uninstaller ---- }

function IsAsked(Option: String): Boolean;
var
  Number: Integer;
begin
  Result := False;
  for Number := 1 to ParamCount do
    if CompareText(ParamStr(Number), Option) = 0 then
      Result := True;
end;

{ The number a JSON object has under Key itself, not under one of the objects in it. Empty when there is none. }
function NumberIn(Json, Key: String): String;
var
  At, Depth, Start: Integer;
  Text: String;
begin
  Result := '';
  Depth := 0;
  At := 1;
  while At <= Length(Json) do
  begin
    case Json[At] of
      '{', '[': Depth := Depth + 1;
      '}', ']': Depth := Depth - 1;
      '"':
        begin
          At := At + 1;
          Start := At;
          while (At <= Length(Json)) and (Json[At] <> '"') do
          begin
            if Json[At] = '\' then
              At := At + 1;
            At := At + 1;
          end;
          Text := Copy(Json, Start, At - Start);
          if (Depth = 1) and (Text = Key) then
          begin
            At := At + 1;
            while (At <= Length(Json)) and ((Json[At] = ':') or (Json[At] = ' ')) do
              At := At + 1;
            while (At <= Length(Json)) and (Json[At] >= '0') and (Json[At] <= '9') do
            begin
              Result := Result + Json[At];
              At := At + 1;
            end;
            Exit;
          end;
        end;
    end;
    At := At + 1;
  end;
end;

{ Whether to go on although the folders were not given back: their files that are online only then can't be opened. }
function MayGoOn(Why: String): Boolean;
begin
  Result := GoesAnyway;
  if not Result then
    Result := SuppressibleMsgBox('Asya Drive couldn''t turn its folders back into ordinary ones:' + #13#10 + #13#10 + Why + #13#10 +
      'You can try again later. If you remove it anyway, no file on this computer or in your cloud drive is deleted, but files ' +
      'that are online only can''t be opened in these folders until Asya Drive is installed again.' + #13#10 + #13#10 +
      'Remove it anyway?', mbError, MB_YESNO or MB_DEFBUTTON2, IDNO) = IDYES;
  GoesAnyway := Result;
end;

function InitializeUninstall: Boolean;
var
  Code: Integer;
  Printed, Complaint: String;
begin
  Result := True;
  while CheckForMutexes(ExpandConstant('Global\{#Id}.Setup.{username}')) or not StaysAlone do
    if SuppressibleMsgBox('Asya Drive is being installed or removed already. Wait for that to end, then try again.', mbError,
      MB_RETRYCANCEL, IDCANCEL) <> IDRETRY then
    begin
      Result := False;
      Exit;
    end;
  { No Setup begins while this one asks. }
  CreateMutex(ExpandConstant('Global\{#Id}.Setup.{username}'));
  GiveNamesBack;
  GoesAnyway := IsAsked('/REMOVEANYWAY');
  { Nothing is closed before the user said yes. The question starts the service when it doesn't run (DeinitializeUninstall). }
  Ran := Runs(InPlace('asya-drived.exe'));
  HasBegun := True;
  Named := '0';
  Code := Ask('before-removal --check --json', Printed, Complaint);
  if Code = OnlineOnly then
  begin
    Named := NumberIn(Printed, 'online_only_files');
    if Named = '' then
    begin
      Code := 1;
      Complaint := 'The answer of the service was not understood.' + #13#10;
    end
    else
      { Without anybody to ask it goes on: these files are in the cloud drive. }
      Result := SuppressibleMsgBox('Files that are online only leave this computer and stay in your cloud drive. There are ' + Named + '.' + #13#10 + #13#10 +
        'To keep them here, cancel, open Asya Drive and choose Keep everything on this computer.' + #13#10 + #13#10 +
        'Files that are on this computer stay in their folders.', mbConfirmation, MB_OKCANCEL, IDOK) = IDOK;
  end;
  if (Code <> Done) and (Code <> OnlineOnly) then
    Result := MayGoOn(Complaint);
  if not Result then
    Exit;
  DataGoes := IsAsked('/REMOVEDATA');
  if not DataGoes then
    DataGoes := SuppressibleMsgBox('Remove your accounts from this computer too?' + #13#10 + #13#10 +
      'This deletes the saved sign-ins, the settings and what Asya Drive knows about your files. Your files stay, here and in your ' +
      'cloud drive.' + #13#10 + #13#10 + 'With "No" your accounts are there again when you install Asya Drive again.',
      mbConfirmation, MB_YESNO or MB_DEFBUTTON2, IDNO) = IDYES;
end;

{ The name Windows knows this user by. Inno Setup can't say it, so a value of ours is looked for among the users. }
function UsersId: String;
var
  Users: TArrayOfString;
  Number: Integer;
  Mark, Found: String;
begin
  Result := '';
  Mark := GetDateTimeString('yyyymmddhhnnsszzz', #0, #0) + IntToStr(Random(1000000));
  if not RegWriteStringValue(HKCU, UninstallKey, 'AsyaDriveMark', Mark) then
    Exit;
  if RegGetSubkeyNames(HKU, '', Users) then
    for Number := 0 to GetArrayLength(Users) - 1 do
      if RegQueryStringValue(HKU, Users[Number] + '\' + UninstallKey, 'AsyaDriveMark', Found) and (Found = Mark) then
        Result := Users[Number];
  RegDeleteValue(HKCU, UninstallKey, 'AsyaDriveMark');
end;

{ What is left of our folders in Explorer's list, which is the computer's: this user's only. }
procedure ForgetFolders;
var
  User, Ours: String;
  Folders: TArrayOfString;
  Number: Integer;
begin
  User := UsersId;
  if (User = '') or not RegGetSubkeyNames(HKLM64, FoldersKey, Folders) then
    Exit;
  Ours := Lowercase('AsyaDrive!' + User + '!');
  for Number := 0 to GetArrayLength(Folders) - 1 do
    if Pos(Ours, Lowercase(Folders[Number])) = 1 then
      if not RegDeleteKeyIncludingSubkeys(HKLM64, FoldersKey + '\' + Folders[Number]) then
        Log('Left behind: ' + Folders[Number]);
end;

{ The saved sign-ins. False when one is left. Windows' own program lists them; its words are in the user's language, the names are not. }
function ForgetSignIns: Boolean;
var
  Output: TExecOutput;
  Code, Turn, Number, At: Integer;
  Line: String;
begin
  Result := False;
  try
    for Turn := 1 to 2 do
    begin
      if not ExecAndCaptureOutput(ExpandConstant('{sys}\cmdkey.exe'), '/list', '', SW_HIDE, ewWaitUntilTerminated, Code, Output) then
        Exit;
      Result := True;
      for Number := 0 to GetArrayLength(Output.StdOut) - 1 do
      begin
        Line := Output.StdOut[Number];
        At := Pos(Secrets, Line);
        if At = 0 then
          Continue;
        Result := False;
        { The quotes are around the name only. With one before the slash cmdkey deletes nothing, and says 0. }
        if Turn = 1 then
          Exec(ExpandConstant('{sys}\cmdkey.exe'), '/delete:"' + Trim(Copy(Line, At, Length(Line))) + '"', '', SW_HIDE,
            ewWaitUntilTerminated, Code);
      end;
    end;
  except
    Log(GetExceptionMessage);
    Result := False;
  end;
end;

{ Whether the service starts at login: it has its entry, and the user did not switch that off in the Task Manager. }
function StartsAtLogin: Boolean;
var
  Approved: AnsiString;
begin
  Result := RegValueExists(HKCU, RunKey, '{#Name}');
  if Result and RegQueryBinaryValue(HKCU, ApprovedKey, '{#Name}', Approved) and (Length(Approved) > 0) then
    Result := Ord(Approved[1]) mod 2 = 0;
end;

{ For the next installation (TakeLoginBack). It goes with the accounts when they go. }
procedure KeepLogin;
var
  Folder: String;
begin
  Folder := ExpandConstant('{localappdata}\{#Name}');
  if StartsAtLogin and DirExists(Folder) and not SaveStringToFile(Folder + '\' + LoginFile, '', False) then
    Log('Starting at login is not kept for the next installation.');
end;

procedure CurUninstallStepChanged(Step: TUninstallStep);
var
  Code, Number: Integer;
  Printed, Complaint, Folder: String;
  AreGivenBack: Boolean;
begin
  if Step <> usUninstall then
    Exit;
  { Nothing was removed yet, and Abort ends it here. The window first: it would start the service again. }
  CloseWindow;
  Code := Ask('before-removal --yes --online-only ' + Named, Printed, Complaint);
  if Code = OnlineOnly then
    Complaint := 'More files are online only than a moment ago.' + #13#10;
  AreGivenBack := (Code = Done) or (Code = StillRuns);
  if not AreGivenBack and not MayGoOn(Complaint) then
    Abort;
  { Nothing runs after Done. }
  while not EndPrograms do
    if SuppressibleMsgBox('Asya Drive is still running. Close it, then go on.', mbError, MB_RETRYCANCEL, IDCANCEL) <> IDRETRY then
      Abort;
  IsRemoved := True;
  { This version is the one that is removed, so no other one counts. }
  for Number := 1 to 9 do
    Retire(BeforeNumber(Number));
  SweepBefores;

  KeepLogin;
  RegDeleteValue(HKCU, RunKey, '{#Name}');
  RegDeleteValue(HKCU, ApprovedKey, '{#Name}');
  { A folder that is still registered keeps its name. }
  if AreGivenBack then
    ForgetFolders;
  if not DataGoes then
    Exit;
  Folder := ExpandConstant('{localappdata}\{#Name}');
  if not AreGivenBack then
  begin
    { What is in there says which files are online only. }
    SuppressibleMsgBox('Your accounts stay on this computer, in ' + Folder + ', because the folders couldn''t be turned back.', mbError, MB_OK, IDOK);
    Exit;
  end;
  if not ForgetSignIns then
    SuppressibleMsgBox('The saved sign-ins could not be removed. You find them in Windows'' Credential Manager.', mbError, MB_OK, IDOK);
  { It never follows a link to another folder. }
  if DirExists(Folder) and not DelTree(Folder, True, True, True) then
    SuppressibleMsgBox('Not everything could be removed. The rest is in ' + Folder + '.', mbError, MB_OK, IDOK);
end;

{ When nothing was removed, the service is as it was before: also after a "No" to Windows' own question. }
procedure DeinitializeUninstall;
var
  Printed, Complaint: String;
begin
  if IsRemoved or not HasBegun then
    Exit;
  if Ran then
    StartService
  else if Runs(InPlace('asya-drived.exe')) then
    Ask('quit', Printed, Complaint);
end;
