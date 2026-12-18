; UM2API Windows 安装程序。由 build_release.py 准备四个明确列出的文件。
#ifndef ReleaseVersion
  #error ReleaseVersion is required
#endif
#ifndef VersionInfoVersion
  #error VersionInfoVersion is required
#endif

#define PayloadPath AddBackslash(SourcePath) + "payload\UM2API.exe"
#define PayloadProductName Trim(GetStringFileInfo(PayloadPath, "ProductName"))
#define PayloadProductVersion Trim(GetStringFileInfo(PayloadPath, "ProductVersion"))
#if (PayloadProductName == "UM2API") && (PayloadProductVersion == ReleaseVersion)
  #define PayloadVersionMatches 1
#else
  #define PayloadVersionMatches 0
#endif

[Setup]
AppId={{049CAC46-17DB-44B8-B241-1BDD26BFFDD6}
AppName=UM2API
AppVersion={#ReleaseVersion}
AppVerName=UM2API {#ReleaseVersion}
VersionInfoVersion={#VersionInfoVersion}
#ifdef PreviewBuild
VersionInfoDescription=UM2API 本地预览安装程序
#else
VersionInfoDescription=UM2API Windows 安装程序
#endif
VersionInfoCompany=UM2API
AppPublisher=UM2API
SetupArchitecture=x64
ArchitecturesAllowed=x64compatible
PrivilegesRequired=lowest
DefaultDirName={localappdata}\Programs\UM2API
DisableDirPage=no
DisableProgramGroupPage=yes
UsePreviousAppDir=yes
WizardStyle=modern
OutputBaseFilename=UM2API-Setup-x64
Compression=lzma2/normal
SolidCompression=yes
AppMutex=Local\UM2API
SetupMutex=Local\UM2API-Setup
CloseApplications=no
RestartApplications=no
UninstallDisplayIcon={app}\UM2API.exe
UninstallDisplayName=UM2API {#ReleaseVersion}
ShowLanguageDialog=no
#ifdef IsolatedVerification
; 验证副本只在临时目录内落盘，不创建用户卸载项、快捷方式或修改自启。
CreateUninstallRegKey=no
UsePreviousTasks=no
#endif

[Languages]
Name: "zhcn"; MessagesFile: "compiler:Languages\ChineseSimplified.isl"
Name: "en"; MessagesFile: "compiler:Default.isl"

[CustomMessages]
zhcn.StartMenuShortcut=创建开始菜单快捷方式
en.StartMenuShortcut=Create a Start menu shortcut
zhcn.ChooseSeparateFolder=请选择空目录或原 UM2API 安装目录。不能安装到便携版或用户数据目录。
en.ChooseSeparateFolder=Select an empty folder or the existing UM2API installation. Keep the portable copy and user data separate.
zhcn.PayloadVersionMismatch=内置主程序 UM2API.exe 的产品名称或版本与安装包不一致，或缺少版本资源。安装已停止，未覆盖文件或用户数据。
en.PayloadVersionMismatch=The bundled UM2API.exe has a different product name or version than this installer, or its version resource is missing. Setup stopped before overwriting files or user data.

#ifndef IsolatedVerification
[Tasks]
Name: "startmenu"; Description: "{cm:StartMenuShortcut}"; GroupDescription: "{cm:AdditionalIcons}"
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Icons]
Name: "{userprograms}\UM2API"; Filename: "{app}\UM2API.exe"; WorkingDir: "{app}"; Tasks: startmenu; AppUserModelID: "UM2API"
Name: "{userdesktop}\UM2API"; Filename: "{app}\UM2API.exe"; WorkingDir: "{app}"; Tasks: desktopicon; AppUserModelID: "UM2API"
#endif

[Files]
Source: "payload\UM2API.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "payload\um-gateway.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "payload\ThirdParty.zip"; DestDir: "{app}"; Flags: ignoreversion
Source: "payload\Readme.txt"; DestDir: "{app}"; Flags: ignoreversion

[Code]
const
  PayloadVersionMatches = {#PayloadVersionMatches};

function DirectoryInUse(const Folder: String): Boolean;
var
  Item: TFindRec;
begin
  Result := False;
  if FindFirst(AddBackslash(Folder) + '*', Item) then
  try
    repeat
      if (Item.Name <> '.') and (Item.Name <> '..') then
      begin
        Result := True;
        break;
      end;
    until not FindNext(Item);
  finally
    FindClose(Item);
  end;
end;

function WithinPortableTree(Folder: String): Boolean;
var
  Parent, Marker: String;
begin
  Folder := RemoveBackslashUnlessRoot(Folder);
  Result := True;
  while Folder <> '' do
  begin
    Marker := AddBackslash(Folder) + 'portable.flag';
    if FileExists(Marker) or DirExists(Marker) then
      exit;
    Parent := ExtractFileDir(Folder);
    if Length(Parent) >= Length(Folder) then
      break;
    Folder := Parent;
  end;
  Result := False;
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  Folder, DataDir: String;
begin
  if PayloadVersionMatches = 0 then
  begin
    Result := CustomMessage('PayloadVersionMismatch');
    exit;
  end;
  Folder := AddBackslash(ExpandFileName(ExpandConstant('{app}')));
  DataDir := AddBackslash(ExpandConstant('{localappdata}\UM2API'));
  Result := CustomMessage('ChooseSeparateFolder');
  if (CompareText(Copy(Folder, 1, Length(DataDir)), DataDir) = 0) or
     WithinPortableTree(Folder) then
    exit;
  if DirectoryInUse(Folder) and not
     (FileExists(Folder + 'UM2API.exe') and FileExists(Folder + 'um-gateway.exe') and
      FileExists(Folder + 'unins000.dat')) then
    exit;
  Result := '';
end;

#ifndef IsolatedVerification
procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Command: String;
begin
  if CurUninstallStep = usPostUninstall then
    if RegQueryStringValue(HKCU, 'Software\Microsoft\Windows\CurrentVersion\Run', 'UM2API', Command) and
        (CompareText(Command, '"' + ExpandConstant('{app}\UM2API.exe') + '" --tray') = 0) then
      RegDeleteValue(HKCU, 'Software\Microsoft\Windows\CurrentVersion\Run', 'UM2API');
end;
#endif
