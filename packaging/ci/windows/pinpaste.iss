; Inno Setup 6 installer definition for PinPaste (Windows x64 and arm64 only).
#ifndef PinPasteVersion
  #error "PinPasteVersion preprocessor define is required"
#endif
#ifndef PinPasteArch
  #error "PinPasteArch preprocessor define is required (x64 or arm64)"
#endif
#ifndef PinPasteStageDir
  #error "PinPasteStageDir preprocessor define is required"
#endif
#ifndef PinPasteOutDir
  #error "PinPasteOutDir preprocessor define is required"
#endif
#ifndef PinPasteIconFile
  #error "PinPasteIconFile preprocessor define is required"
#endif
#ifndef PinPasteWinSparkleDir
  #error "PinPasteWinSparkleDir preprocessor define is required"
#endif

#if PinPasteArch == "arm64"
  #define ArchAllowed "arm64"
  #define ArchInstall64 "arm64"
#elif PinPasteArch == "x64"
  #define ArchAllowed "x64compatible"
  #define ArchInstall64 "x64compatible"
#else
  #error "Unsupported PinPasteArch (expected x64 or arm64)"
#endif

[Setup]
AppId={{8E92D6D4-478B-4B94-9A0A-7D9C1A7F3C10}
AppName=PinPaste
AppVersion={#PinPasteVersion}
AppVerName=PinPaste {#PinPasteVersion} ({#PinPasteArch})
AppPublisher=PinPaste Contributors
AppPublisherURL=https://github.com/leaker/pinpaste
AppSupportURL=https://github.com/leaker/pinpaste/issues
AppUpdatesURL=https://github.com/leaker/pinpaste/releases
DefaultDirName={autopf}\PinPaste
DefaultGroupName=PinPaste
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
ArchitecturesAllowed={#ArchAllowed}
ArchitecturesInstallIn64BitMode={#ArchInstall64}
OutputDir={#PinPasteOutDir}
OutputBaseFilename=PinPaste-{#PinPasteVersion}-windows-{#PinPasteArch}-setup
SetupIconFile={#PinPasteIconFile}
UninstallDisplayIcon={app}\pinpaste.exe
UninstallDisplayName=PinPaste
Compression=lzma2/ultra64
SolidCompression=yes
WizardStyle=modern
CloseApplications=force
RestartApplications=no
MinVersion=10.0.19041

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#PinPasteStageDir}\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#PinPasteStageDir}\pinpaste.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#PinPasteStageDir}\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#PinPasteStageDir}\README.zh-CN.md"; DestDir: "{app}"; Flags: ignoreversion skipifsourcedoesntexist
Source: "{#PinPasteStageDir}\assets\*"; DestDir: "{app}\assets"; Flags: ignoreversion recursesubdirs
Source: "{#PinPasteStageDir}\packaging\*"; DestDir: "{app}\packaging"; Flags: ignoreversion recursesubdirs
Source: "{#PinPasteStageDir}\LICENSE-OFL.txt"; DestDir: "{app}"; Flags: ignoreversion skipifsourcedoesntexist
Source: "{#PinPasteWinSparkleDir}\WinSparkle.dll"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#PinPasteWinSparkleDir}\LICENSE-WinSparkle.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#PinPasteWinSparkleDir}\LICENSE-WinSparkle-Expat.txt"; DestDir: "{app}"; Flags: ignoreversion

[Dirs]
Name: "{app}\.pinpaste-installed"

[Icons]
Name: "{autoprograms}\PinPaste"; Filename: "{app}\pinpaste.exe"
Name: "{autodesktop}\PinPaste"; Filename: "{app}\pinpaste.exe"; Tasks: desktopicon

[Registry]
; Clean up user Launch-at-Login registry entry when PinPaste is uninstalled.
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: none; ValueName: "PinPaste"; Flags: uninsdeletevalue

[Run]
Filename: "{app}\pinpaste.exe"; Description: "{cm:LaunchProgram,PinPaste}"; Flags: nowait postinstall skipifsilent
