#ifndef ExeSource
  #define ExeSource "..\release\ALL-TS-Mod-Manager.exe"
#endif
#ifndef OutDir
  #define OutDir "..\release"
#endif

[Setup]
; Preserve AppId=HaulPack so users upgrading from legacy HaulPack installers
; receive a seamless in-place upgrade with a single Apps & Features entry.
AppId=HaulPack
AppMutex=Local\HaulPack_SingleInstance_Mutex
AppName=ALL TS Mod Manager
AppVersion=1.3.3
AppPublisher=ALL TS Mod Manager
DefaultDirName={localappdata}\Programs\ALL TS Mod Manager
DefaultGroupName=ALL TS Mod Manager
UninstallDisplayIcon={app}\ALL-TS-Mod-Manager.exe
OutputDir={#OutDir}
OutputBaseFilename=ALL-TS-Mod-Manager-Setup
SetupIconFile=..\assets\icon.ico
Compression=lzma2
SolidCompression=yes
PrivilegesRequired=lowest

[Tasks]
Name: "desktopicon"; Description: "Create a &desktop shortcut"; GroupDescription: "Additional icons:"; Flags: unchecked

[InstallDelete]
; Clean up legacy executable and shortcuts when upgrading in-place from HaulPack
Type: files; Name: "{app}\HaulPack.exe"
Type: files; Name: "{app}\ALL TS Mod Manager.exe"
Type: files; Name: "{group}\HaulPack.lnk"
Type: files; Name: "{autodesktop}\HaulPack.lnk"

[Files]
Source: "{#ExeSource}"; DestDir: "{app}"; DestName: "ALL-TS-Mod-Manager.exe"; Flags: ignoreversion

[Icons]
Name: "{group}\ALL TS Mod Manager"; Filename: "{app}\ALL-TS-Mod-Manager.exe"
Name: "{autodesktop}\ALL TS Mod Manager"; Filename: "{app}\ALL-TS-Mod-Manager.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\ALL-TS-Mod-Manager.exe"; Description: "Launch ALL TS Mod Manager"; Flags: nowait postinstall skipifsilent
