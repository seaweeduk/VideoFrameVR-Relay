#define AppKey "io.github.seaweeduk.VideoFrameVRRelay"
#define ExeName "videoframevr-relay.exe"
#define Desktop "..\..\crates\desktop\"
#ifndef RelayExe
  #define RelayExe Desktop + "target\release\" + ExeName
#endif
#define Product GetFileDescriptionString(RelayExe)
#define Version GetFileProductVersionString(RelayExe)
#if Product == "" || Version == ""
  #error Build the Windows desktop executable with its icon and version first.
#endif

[Setup]
AppId={#AppKey}
AppName={#Product}
AppVersion={#Version}
AppPublisher=VideoFrameVR
VersionInfoVersion={#Version}
SetupArchitecture=x64
PrivilegesRequired=lowest
DefaultDirName={userpf}\{#Product}
DisableWelcomePage=no
DisableReadyPage=yes
DisableDirPage=yes
DisableProgramGroupPage=yes
UninstallDisplayName={#Product}
UninstallDisplayIcon={app}\{#ExeName}
SetupIconFile={#Desktop}assets\icon.ico
WizardStyle=modern dynamic
WizardSmallImageFile={#Desktop}assets\icon-256.png
WizardImageFile=wizard.png
OutputDir={#Desktop}target\installer
OutputBaseFilename=VideoFrameVR-Relay-{#Version}-x64-Setup
CloseApplications=no

[Files]
; CurStepChanged checks the version before Setup touches the installation.
Source: "{#RelayExe}"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\openssl-notices.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\pairing-notices.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\dependency-notices.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\rune-notices.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\sponsorblock-notice.txt"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{userprograms}\{#Product}"; Filename: "{app}\{#ExeName}"; AppUserModelID: "{#AppKey}"

[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: none; ValueName: "{#AppKey}"; Flags: dontcreatekey uninsdeletevalue

; With PrivilegesRequired=lowest, Inno Setup 7.1.1 passes RedirectionGuard
; to postinstall processes. Open from Start so uv can use its Python junction.
[Messages]
WelcomeLabel1=Install [name]
WelcomeLabel2=Watch Twitch and YouTube in your headset while Relay runs on this PC.%n%nSetup installs Relay for your Windows account. If you're updating, you'll keep your settings and paired headsets.
ButtonNext=&Install
ClickNext=
FinishedHeadingLabel={#Product} is ready
FinishedLabel=Choose Finish, then open {#Product} from the Windows Start menu.%n%nIn your headset, open VideoFrameVR and go to Settings → Relay. If you've already paired, your headset reconnects automatically.
ClickFinish=
ConfirmUninstall=Remove %1 from this PC?%n%nYou'll keep your settings, paired headsets and video tools.

[Code]
// Closing the window can leave Relay running in the tray. Check the installed
// image before either operation, without interrupting playback or changing it.
function RelayClosed: Boolean;
var
  Path: String;
  Stream: TFileStream;
begin
  Path := ExpandConstant('{app}\{#ExeName}');
  Result := True;
  while FileExists(Path) do begin
    try
      Stream := TFileStream.Create(Path, fmOpenWrite or fmShareDenyNone);
      Stream.Free;
      exit;
    except
      Log(GetExceptionMessage);
    end;
    if SuppressibleMsgBox('Windows is still using {#Product}.' + #13#10#13#10 +
      'Close Relay. If its icon is next to the clock, right-click it and choose Quit. Then try again.',
      mbInformation, MB_RETRYCANCEL, IDCANCEL) <> IDRETRY then begin
      Result := False;
      exit;
    end;
  end;
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  if not RelayClosed then
    Result := 'Relay is still running. Your installation has not changed.';
end;

// A per-file prompt would still change the version in Installed apps on decline.
procedure CurStepChanged(CurStep: TSetupStep);
var
  Installed, Incoming: Int64;
begin
  if CurStep <> ssInstall then exit;
  if not GetPackedVersion(ExpandConstant('{app}\{#ExeName}'), Installed) then exit;
  if not StrToVersion('{#Version}', Incoming) then Abort;
  if ComparePackedVersion(Installed, Incoming) <= 0 then exit;
  if SuppressibleTaskDialogMsgBox('Restore {#Product} {#Version}?',
      'A newer version is installed. Restoring the older version keeps your settings and paired headsets.',
      mbConfirmation, MB_YESNO, ['Keep the newer version', 'Restore {#Version}'], 0, IDYES) <> IDNO then
    Abort;
end;

function InitializeUninstall: Boolean;
begin
  Result := RelayClosed;
end;
