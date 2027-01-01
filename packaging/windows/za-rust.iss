; Inno Setup 6 installer script for Za-Rust (Windows x64 user-level install — zero UAC required)

#ifndef MyAppVersion
  #error "Pass MyAppVersion from Cargo.toml"
#endif

[Setup]
AppId={{B8C55847-F23A-4F72-AC9B-A964AB092DCB}
AppName=Za-Rust
AppVersion={#MyAppVersion}
AppVerName=Za-Rust {#MyAppVersion}
AppPublisher=Za-Rust Contributors
AppPublisherURL=https://github.com/kingbone2006/Za-Rust
AppSupportURL=https://github.com/kingbone2006/Za-Rust/issues
DefaultDirName={autopf}\Za-Rust
DefaultGroupName=Za-Rust
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir=..\..\dist
OutputBaseFilename=Za-Rust-Setup-x64
SetupIconFile=..\..\assets\Za-Rust.ico
UninstallDisplayIcon={app}\za-rust.exe
UninstallDisplayName=Za-Rust
Compression=lzma2/ultra64
SolidCompression=yes
WizardStyle=modern
CloseApplications=yes

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"

[Files]
Source: "..\..\target\release\za-rust.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\assets\Za-Rust.ico"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\assets\Za-Rust.png"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\dist\za-rust-windows-x64\bin\ffmpeg.exe"; DestDir: "{app}\bin"; Flags: ignoreversion
Source: "..\..\dist\za-rust-windows-x64\bin\ffprobe.exe"; DestDir: "{app}\bin"; Flags: ignoreversion
Source: "..\..\dist\za-rust-windows-x64\bin\FFMPEG-LICENSE.txt"; DestDir: "{app}\bin"; Flags: ignoreversion skipifsourcedoesntexist

[Icons]
Name: "{autoprograms}\Za-Rust"; Filename: "{app}\za-rust.exe"; IconFilename: "{app}\Za-Rust.ico"; AppUserModelID: "ZaRust.Desktop.1"
Name: "{autodesktop}\Za-Rust"; Filename: "{app}\za-rust.exe"; IconFilename: "{app}\Za-Rust.ico"; AppUserModelID: "ZaRust.Desktop.1"; Tasks: desktopicon

[Registry]
Root: HKCU; Subkey: "Software\Classes\AppUserModelId\ZaRust.Desktop.1"; ValueType: string; ValueName: "DisplayName"; ValueData: "Za-Rust"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\AppUserModelId\ZaRust.Desktop.1"; ValueType: string; ValueName: "IconUri"; ValueData: "{app}\Za-Rust.png"; Flags: uninsdeletekey

[Run]
Filename: "{app}\za-rust.exe"; Description: "{cm:LaunchProgram,Za-Rust}"; Flags: nowait postinstall skipifsilent runasoriginaluser
