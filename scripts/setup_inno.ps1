# 从固定的官方安装包展开便携编译器，不注册程序或改 PATH。
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Destination,
    [string]$InstallerPath
)
$ErrorActionPreference = 'Stop'
$expected = '8a5a6711c3766a6e5fb74f280ba0e3551e719ce94538d901fdbd1f8f9920b3f0'
$url = 'https://github.com/jrsoftware/issrc/releases/download/is-7_1_1/innosetup-7.1.1-x64.exe'
$root = [IO.Path]::GetFullPath($Destination)
if (Test-Path -LiteralPath $root) { throw 'Inno Setup 输出目录已经存在' }
$null = New-Item -Path $root -ItemType Directory
if (-not $InstallerPath) {
    $InstallerPath = Join-Path $root 'innosetup-7.1.1-x64.exe'
    Invoke-WebRequest -Uri $url -OutFile $InstallerPath -TimeoutSec 180
}
$installer = (Resolve-Path -LiteralPath $InstallerPath).Path
if ((Get-FileHash -LiteralPath $installer -Algorithm SHA256).Hash -ne $expected) {
    throw 'Inno Setup 安装包摘要不符'
}
$compiler = Join-Path $root 'compiler'
$arguments = @(
    '/PORTABLE=1', '/CURRENTUSER', '/SP-', '/VERYSILENT', '/SUPPRESSMSGBOXES',
    '/NORESTART', '/NOICONS', '/TASKS=""', "/DIR=""$compiler""", "/LOG=""$root\inno.log"""
)
$process = Start-Process -FilePath $installer -ArgumentList $arguments -WindowStyle Hidden -PassThru -Wait
if ($process.ExitCode -ne 0) { throw "无法展开便携编译器，退出码 $($process.ExitCode)" }
foreach ($name in @('ISCC.exe', 'Languages\ChineseSimplified.isl', 'Default.isl')) {
    if (-not (Test-Path -LiteralPath (Join-Path $compiler $name) -PathType Leaf)) {
        throw "便携编译器缺少 $name"
    }
}
$env:UM2API_ISCC = Join-Path $compiler 'ISCC.exe'
Write-Host '已校验并展开 Inno Setup 7.1.1 x64'
