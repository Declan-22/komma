; Komma Windows Installer (Inno Setup 6)
; Invoked via:
;   iscc /DAppVersion=0.2.0 /DAppArch=x64 /DStageDir=path\to\stage /DOutDir=path\to\dist packaging\windows\komma.iss

#ifndef AppVersion
  #define AppVersion "0.1.0"
#endif
#ifndef AppArch
  #define AppArch "x64"
#endif
#ifndef StageDir
  #define StageDir "..\..\dist\stage-windows-x64"
#endif
#ifndef OutDir
  #define OutDir "..\..\dist"
#endif

#if AppArch == "arm64"
  #define ArchAllowed "arm64"
  #define ArchInstall64 "arm64"
#else
  #define ArchAllowed "x64compatible"
  #define ArchInstall64 "x64compatible"
#endif

[Setup]
AppId={{8E92D6F1-5A34-4B7C-9D81-2C6F4A1E9B03}
AppName=Komma
AppVersion={#AppVersion}
AppVerName=Komma {#AppVersion}
AppPublisher=Komma
AppPublisherURL=https://komma.so
AppSupportURL=https://komma.so
AppUpdatesURL=https://komma.so
DefaultDirName={localappdata}\Programs\Komma
DefaultGroupName=Komma
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
ArchitecturesAllowed={#ArchAllowed}
ArchitecturesInstallIn64BitMode={#ArchInstall64}
OutputDir={#OutDir}
OutputBaseFilename=Komma-Setup-windows-{#AppArch}
SetupIconFile=..\..\assets\icons\komma.ico
UninstallDisplayIcon={app}\komma.exe
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
CloseApplications=force
CloseApplicationsFilter=komma.exe,komma-llm.exe
RestartApplications=no
VersionInfoVersion={#AppVersion}
VersionInfoCompany=Komma
VersionInfoProductName=Komma
VersionInfoDescription=Komma Installer

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#StageDir}\komma.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\komma-llm.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\*.dll"; DestDir: "{app}"; Flags: ignoreversion skipifsourcedoesntexist

[Icons]
Name: "{autoprograms}\Komma"; Filename: "{app}\komma.exe"
Name: "{autodesktop}\Komma"; Filename: "{app}\komma.exe"; Tasks: desktopicon

[Run]
; Runs both when user clicks Finish AND when launched silently by the in-app updater (/VERYSILENT),
; ensuring Komma always relaunches cleanly after an update.
Filename: "{app}\komma.exe"; Description: "{cm:LaunchProgram,Komma}"; Flags: nowait postinstall
