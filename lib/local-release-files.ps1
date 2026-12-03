# 供本机发布与只读核验共同使用的产物身份。
function Assert-LocalReleasePaths {
    param([string[]]$Paths)
    foreach ($path in $Paths) {
        if ((Test-Path -LiteralPath $path) -and
                ((Get-Item -LiteralPath $path -Force).Attributes -band [IO.FileAttributes]::ReparsePoint)) {
            throw "本机发布路径含重解析点：$path"
        }
    }
}

function Get-LocalWebTreeHash {
    param([string]$Path)
    Assert-LocalReleasePaths @($Path)
    $base = (Get-Item -LiteralPath $Path).FullName.TrimEnd('\', '/')
    $directories = [Collections.Generic.Stack[string]]::new()
    $directories.Push($base)
    $files = [Collections.Generic.List[string]]::new()
    while ($directories.Count) {
        foreach ($item in Get-ChildItem -LiteralPath ($directories.Pop()) -Force) {
            if ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) {
                throw "本机前端包含重解析点：$($item.FullName)"
            }
            if ($item.PSIsContainer) { $directories.Push($item.FullName) }
            else {
                $file = $item.FullName.Substring($base.Length + 1).Replace('\', '/')
                $files.Add("$file $((Get-FileHash -LiteralPath $item.FullName).Hash)")
            }
        }
    }
    $files.Sort([StringComparer]::Ordinal)
    $digest = [Security.Cryptography.SHA256]::Create()
    try {
        $bytes = [Text.Encoding]::UTF8.GetBytes(($files -join "`n"))
        [BitConverter]::ToString($digest.ComputeHash($bytes)).Replace('-', '')
    } finally { $digest.Dispose() }
}
