; AetherDrop by Mitsu (Rust Native Edition) installer — Inno Setup 6.
; Per-user installation: no administrator rights required.

#ifndef AppVersion
  #define AppVersion "1.0.5"
#endif
#ifndef NumericVersion
  #define NumericVersion "1.0.5.0"
#endif
#ifndef SourceDir
  #define SourceDir "..\dist\AetherDrop"
#endif
#ifndef OutputDir
  #define OutputDir "..\dist"
#endif

[Setup]
AppId={{8F3C2E5A-7B1D-4C9E-A6F2-0D4B9E7C1A35}
AppName=AetherDrop
AppVersion={#AppVersion}
AppVerName=AetherDrop {#AppVersion}
AppPublisher=Mitsu
AppPublisherURL=https://github.com/xyris-co/aetherdrop
AppSupportURL=https://github.com/xyris-co/aetherdrop/issues
AppUpdatesURL=https://github.com/xyris-co/aetherdrop/releases
AppCopyright=© 2026 AetherDrop by Mitsu · MIT License
VersionInfoVersion={#NumericVersion}
VersionInfoProductName=AetherDrop
VersionInfoDescription=AetherDrop Setup by Mitsu (Rust Native Edition)
DefaultDirName={autopf}\AetherDrop
DefaultGroupName=AetherDrop
DisableProgramGroupPage=yes
DisableDirPage=auto
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.19041
OutputDir={#OutputDir}
OutputBaseFilename=AetherDrop-{#AppVersion}-win-x64-setup
SetupIconFile=..\crates\aetherdrop-app\assets\aetherdrop.ico
UninstallDisplayIcon={app}\AetherDrop.exe
UninstallDisplayName=AetherDrop
LicenseFile=..\LICENSE
Compression=lzma2/normal
SolidCompression=yes
WizardStyle=modern
CloseApplications=yes
CloseApplicationsFilter=AetherDrop.exe
ChangesAssociations=yes

[Languages]
Name: "spanish"; MessagesFile: "compiler:Languages\Spanish.isl"
Name: "english"; MessagesFile: "compiler:Default.isl"
Name: "brazilianportuguese"; MessagesFile: "compiler:Languages\BrazilianPortuguese.isl"
Name: "french"; MessagesFile: "compiler:Languages\French.isl"
Name: "german"; MessagesFile: "compiler:Languages\German.isl"
Name: "arabic"; MessagesFile: "compiler:Languages\Arabic.isl"
Name: "japanese"; MessagesFile: "compiler:Languages\Japanese.isl"

[CustomMessages]
english.TaskStartup=Start AetherDrop when I sign in to Windows
english.TaskDesktop=Create a desktop shortcut
english.GroupOptions=Options:
english.RunNow=Start AetherDrop now
spanish.TaskStartup=Iniciar AetherDrop automáticamente con Windows
spanish.TaskDesktop=Crear acceso directo en el Escritorio
spanish.GroupOptions=Opciones:
spanish.RunNow=Iniciar AetherDrop ahora
brazilianportuguese.TaskStartup=Iniciar o AetherDrop ao entrar no Windows
brazilianportuguese.TaskDesktop=Criar atalho na Área de Trabalho
brazilianportuguese.GroupOptions=Opções:
brazilianportuguese.RunNow=Iniciar o AetherDrop agora
french.TaskStartup=Lancer AetherDrop au démarrage de Windows
french.TaskDesktop=Créer un raccourci sur le Bureau
french.GroupOptions=Options :
french.RunNow=Lancer AetherDrop maintenant
german.TaskStartup=AetherDrop beim Windows-Start automatisch ausführen
german.TaskDesktop=Desktop-Verknüpfung erstellen
german.GroupOptions=Optionen:
german.RunNow=AetherDrop jetzt starten
arabic.TaskStartup=تشغيل AetherDrop تلقائياً عند بدء Windows
arabic.TaskDesktop=إنشاء اختصار على سطح المكتب
arabic.GroupOptions=الخيارات:
arabic.RunNow=تشغيل AetherDrop الآن
japanese.TaskStartup=Windows サインイン時に AetherDrop を自動起動する
japanese.TaskDesktop=デスクトップにショートカットを作成する
japanese.GroupOptions=オプション:
japanese.RunNow=今すぐ AetherDrop を起動する

[Tasks]
Name: "startup"; Description: "{cm:TaskStartup}"; GroupDescription: "{cm:GroupOptions}"
Name: "desktopicon"; Description: "{cm:TaskDesktop}"; GroupDescription: "{cm:GroupOptions}"; Flags: unchecked

[Files]
Source: "{#SourceDir}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{autoprograms}\AetherDrop"; Filename: "{app}\AetherDrop.exe"; Comment: "Convert, edit and manage files without opening an app"
Name: "{autodesktop}\AetherDrop"; Filename: "{app}\AetherDrop.exe"; Tasks: desktopicon

[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "AetherDrop"; \
  ValueData: """{app}\AetherDrop.exe"""; Tasks: startup; Flags: uninsdeletevalue

[Run]
Filename: "{app}\AetherDrop.exe"; Description: "{cm:RunNow}"; Flags: nowait postinstall skipifsilent

[UninstallRun]
Filename: "{sys}\taskkill.exe"; Parameters: "/im AetherDrop.exe /f"; Flags: runhidden; RunOnceId: "StopAetherDrop"

[UninstallDelete]
Type: filesandordirs; Name: "{app}\tools"
Type: files; Name: "{app}\aetherdrop_shellmenu*.dll"
Type: files; Name: "{app}\orbitdrop_shellmenu*.dll"
