; A Network Node for Windows (Inno Setup 6): a per-user install of the ANET Core
; node that needs no administrator rights. The Start menu shortcut runs
; anet-node.exe with no arguments: a mainnet node for this user that opens its
; dashboard at http://127.0.0.1:9090/ (desktop mode, src/desktop.rs).
;
; Built by CI (.github/workflows/node-ci.yml), with the release binary copied
; next to this file as anet-node.exe:
;   ISCC.exe /DAppVersion=0.8.0 packaging\windows\installer.iss
; Output: packaging\windows\anet-node-setup.exe

#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif

[Setup]
AppId={{6A1B7D52-3C0E-4F5B-9E21-A7C4D8F05E3B}
AppName=A Network Node
AppVersion={#AppVersion}
AppVerName=A Network Node {#AppVersion}
AppPublisher=A Network LLC
AppPublisherURL=https://a-network.net/node/
AppSupportURL=https://a-network.net/node/
AppUpdatesURL=https://github.com/A-Network-2026/anet-chain/releases
VersionInfoVersion={#AppVersion}
DefaultDirName={localappdata}\Programs\A Network Node
DisableDirPage=yes
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
OutputDir=.
OutputBaseFilename=anet-node-setup
SetupIconFile=anet.ico
UninstallDisplayIcon={app}\anet.ico
UninstallDisplayName=A Network Node
WizardStyle=modern
Compression=lzma2
SolidCompression=yes

[Tasks]
Name: "startup"; Description: "Start the node when I sign in"; Flags: unchecked
Name: "desktopicon"; Description: "Create a desktop icon"; Flags: unchecked

[Files]
Source: "anet-node.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "anet.ico"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\A Network Node"; Filename: "{app}\anet-node.exe"; IconFilename: "{app}\anet.ico"; Comment: "Check every A Network block on this computer"
Name: "{autodesktop}\A Network Node"; Filename: "{app}\anet-node.exe"; IconFilename: "{app}\anet.ico"; Tasks: desktopicon
Name: "{userstartup}\A Network Node"; Filename: "{app}\anet-node.exe"; IconFilename: "{app}\anet.ico"; Tasks: startup; Flags: runminimized

[Run]
Filename: "{app}\anet-node.exe"; Description: "Start the node now"; Flags: nowait postinstall skipifsilent

[UninstallRun]
Filename: "{sys}\taskkill.exe"; Parameters: "/F /IM anet-node.exe"; Flags: runhidden; RunOnceId: "StopNode"

[Code]
// A running node holds anet-node.exe open: stop it before an update replaces the file.
function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  ResultCode: Integer;
begin
  Exec(ExpandConstant('{sys}\taskkill.exe'), '/F /IM anet-node.exe', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
  Result := '';
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if (CurUninstallStep = usPostUninstall) and not UninstallSilent then
    MsgBox('A Network Node was removed. The chain it verified stays in ' +
      ExpandConstant('{localappdata}') + '\A Network\node; delete that folder to remove it too.',
      mbInformation, MB_OK);
end;
