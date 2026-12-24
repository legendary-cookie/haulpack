[Setup]
AppName=HaulPack
AppVersion=1.2.0
AppPublisher=HaulPack
DefaultDirName={localappdata}\Programs\HaulPack
DefaultGroupName=HaulPack
UninstallDisplayIcon={app}\HaulPack.exe
OutputDir=..\release
OutputBaseFilename=HaulPack-Setup
SetupIconFile=..\assets\icon.ico
Compression=lzma2
SolidCompression=yes
PrivilegesRequired=lowest

[Tasks]
Name: "desktopicon"; Description: "Create a &desktop shortcut"; GroupDescription: "Additional icons:"; Flags: unchecked

[Files]
Source: "..\release\HaulPack.exe"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\HaulPack"; Filename: "{app}\HaulPack.exe"
Name: "{autodesktop}\HaulPack"; Filename: "{app}\HaulPack.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\HaulPack.exe"; Description: "Launch HaulPack"; Flags: nowait postinstall skipifsilent
