; Carrick's Windows installer (Inno Setup 6). Built by packaging/build-windows.ps1,
; which passes the version and where the release programs are:
;   ISCC /DVersion=0.1.0 /DBinDir=<folder with carrick.exe> /DDistDir=<dist> carrick.iss
;
; By default it installs for the current user only, with no administrator
; rights, and puts the folder on that user's PATH so `carrick` works in any
; terminal. An administrator can choose to install it for everyone instead.
;
; It also lets Carrick through Windows Firewall (firewall.ps1), asking once for
; administrator rights when the rules are missing or something blocks Carrick:
; without them, copies on the same network go through the relay. Saying no, or
; having no administrator rights, leaves Carrick installed as before. Uninstalling
; takes the rules away. /NOFIREWALL=1 skips both (the test scripts use it).

#ifndef Version
  #define Version "0.0.0"
#endif

[Setup]
AppId={{6D3B1C52-7A41-4E36-9B0E-2C8F4A1D7E05}
AppName=Carrick
AppVersion={#Version}
AppVerName=Carrick {#Version}
AppPublisher=Johan Socarras
DefaultDirName={autopf}\Carrick
DefaultGroupName=Carrick
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
ChangesEnvironment=yes
OutputDir={#DistDir}
OutputBaseFilename=carrick-{#Version}-setup
SetupIconFile=..\carrick.ico
; The programs carry no icon of their own, so "Installed apps" shows the .ico.
UninstallDisplayIcon={app}\carrick.ico
LicenseFile=..\..\LICENSE-MIT
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"

[Files]
Source: "{#BinDir}\carrick.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#BinDir}\carrick-gui.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\carrick.ico"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\LICENSE-MIT"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\LICENSE-APACHE"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#BinDir}\THIRD-PARTY-LICENSES.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "firewall.ps1"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Carrick"; Filename: "{app}\carrick-gui.exe"; IconFilename: "{app}\carrick.ico"
Name: "{autodesktop}\Carrick"; Filename: "{app}\carrick-gui.exe"; IconFilename: "{app}\carrick.ico"; Tasks: desktopicon

[Registry]
; `carrick autostart on` writes this value; take it away on uninstall too.
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: none; ValueName: "Carrick"; Flags: dontcreatekey uninsdeletevalue
; Carrick registers its name for notifications the first time it shows one.
Root: HKCU; Subkey: "Software\Classes\AppUserModelId\JohanSocarras.Carrick"; ValueType: none; Flags: dontcreatekey uninsdeletekey

[Run]
Filename: "{app}\carrick-gui.exe"; Description: "{cm:LaunchProgram,Carrick}"; Flags: nowait postinstall skipifsilent
; Carrick updating itself runs this installer silently with /RELAUNCH=1, after
; closing its window: the window opens again once the new version is in.
Filename: "{app}\carrick-gui.exe"; Flags: nowait; Check: Relaunch

[Code]
var
  FirstInstall: Boolean;

// Whether Carrick was installed here before (an update) or not. Read before
// anything is installed: setup writes the key it looks for.
function InitializeSetup: Boolean;
var
  Key: String;
begin
  Key := 'Software\Microsoft\Windows\CurrentVersion\Uninstall\{6D3B1C52-7A41-4E36-9B0E-2C8F4A1D7E05}_is1';
  FirstInstall := not (RegKeyExists(HKEY_CURRENT_USER, Key) or RegKeyExists(HKEY_LOCAL_MACHINE, Key));
  Result := True;
end;

// "Start with Windows" comes on with the first install. An update leaves it
// as it was: whoever turned it off keeps it off. Carrick started this way
// only stays open when a restart or a power cut interrupted a transfer.
procedure StartWithWindows;
begin
  if not FirstInstall then exit;
  RegWriteStringValue(HKEY_CURRENT_USER, 'Software\Microsoft\Windows\CurrentVersion\Run', 'Carrick',
    '"' + ExpandConstant('{app}\carrick-gui.exe') + '" --background');
end;

function Relaunch: Boolean;
begin
  Result := ExpandConstant('{param:RELAUNCH|0}') = '1';
end;

// The PATH of the user (or of the machine, when installed for everyone).
function PathRoot: Integer;
begin
  if IsAdminInstallMode then Result := HKEY_LOCAL_MACHINE else Result := HKEY_CURRENT_USER;
end;

function PathKey: String;
begin
  if IsAdminInstallMode then
    Result := 'SYSTEM\CurrentControlSet\Control\Session Manager\Environment'
  else
    Result := 'Environment';
end;

function HasEntry(Path, Dir: String): Boolean;
begin
  Result := Pos(';' + Uppercase(Dir) + ';', ';' + Uppercase(Path) + ';') > 0;
end;

procedure AddToPath(Dir: String);
var
  Path: String;
begin
  if not RegQueryStringValue(PathRoot, PathKey, 'Path', Path) then Path := '';
  if HasEntry(Path, Dir) then exit;
  // Keep the PATH's own style, with or without a trailing ';', so that
  // RemoveFromPath gives back exactly what was there.
  if Path = '' then
    Path := Dir
  else if Copy(Path, Length(Path), 1) = ';' then
    Path := Path + Dir + ';'
  else
    Path := Path + ';' + Dir;
  RegWriteExpandStringValue(PathRoot, PathKey, 'Path', Path);
end;

procedure RemoveFromPath(Dir: String);
var
  Path, Padded: String;
  P: Integer;
begin
  if not RegQueryStringValue(PathRoot, PathKey, 'Path', Path) then exit;
  Padded := ';' + Path + ';';
  P := Pos(';' + Uppercase(Dir) + ';', Uppercase(Padded));
  if P = 0 then exit;
  Delete(Padded, P, Length(Dir) + 1);
  // Take away the padding added above.
  Path := Copy(Padded, 2, Length(Padded) - 2);
  RegWriteExpandStringValue(PathRoot, PathKey, 'Path', Path);
end;

// Windows Firewall, through firewall.ps1 (see the top of this file).
function SkipFirewall: Boolean;
begin
  Result := ExpandConstant('{param:NOFIREWALL|0}') = '1';
end;

// Runs firewall.ps1 with an action; Elevate asks for administrator rights
// (the Windows prompt) when setup does not have them. The exit code, or -1
// when it could not run or the person said no.
function Firewall(Action: String; Elevate: Boolean): Integer;
var
  Shell, Params: String;
  Code: Integer;
begin
  Shell := ExpandConstant('{sys}\WindowsPowerShell\v1.0\powershell.exe');
  Params := '-NoProfile -NonInteractive -ExecutionPolicy Bypass -WindowStyle Hidden -File "'
    + ExpandConstant('{app}\firewall.ps1') + '" -Action ' + Action + ' -Dir "' + ExpandConstant('{app}') + '"';
  Result := -1;
  if Elevate and not IsAdmin then begin
    if ShellExec('runas', Shell, Params, '', SW_HIDE, ewWaitUntilTerminated, Code) then Result := 0;
  end else begin
    if Exec(Shell, Params, '', SW_HIDE, ewWaitUntilTerminated, Code) then Result := Code;
  end;
  Log(Format('Firewall %s: %d (code %d)', [Action, Result, Code]));
end;

procedure LetThroughFirewall;
begin
  if SkipFirewall then exit;
  if Firewall('Check', False) = 0 then exit;
  Firewall('Allow', True);
  // Elevated, the exit code does not come back: look again.
  if Firewall('Check', False) <> 0 then
    Log('Carrick is not let through Windows Firewall: copies on the same network may go through the relay.');
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if CurStep = ssPostInstall then begin
    AddToPath(ExpandConstant('{app}'));
    StartWithWindows;
    LetThroughFirewall;
  end;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  // Before the files go: firewall.ps1 is one of them.
  if (CurUninstallStep = usUninstall) and not SkipFirewall and (Firewall('Has', False) = 0) then
    Firewall('Remove', True);
  if CurUninstallStep = usPostUninstall then RemoveFromPath(ExpandConstant('{app}'));
end;
