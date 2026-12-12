param(
    [Parameter(Mandatory = $true)][string]$ExePath,
    [string]$PngPath = '',
    [switch]$Verify,
    [string]$BackupDir = ''
)

$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing

if (-not (Test-Path -LiteralPath $ExePath)) { throw "缺少目标 exe: $ExePath" }
if ($Verify) {
    Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public static class IconProbe {
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    public static extern IntPtr LoadLibraryExW(string pFileName, IntPtr hFile, uint dwFlags);
    [DllImport("kernel32.dll", SetLastError = true)]
    public static extern bool FreeLibrary(IntPtr hModule);
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    public static extern IntPtr FindResourceW(IntPtr hModule, IntPtr lpName, IntPtr lpType);
}
"@
    $RT_GROUP_ICON = [IntPtr]14
    $found = $false
    $h = [IconProbe]::LoadLibraryExW($ExePath, [IntPtr]::Zero, 0x2)
    if ($h -eq [IntPtr]::Zero) { throw "无法加载 exe 以检查资源: $ExePath" }
    try {
        for ($id = 1; $id -le 16; $id++) {
            if ([IconProbe]::FindResourceW($h, [IntPtr]$id, $RT_GROUP_ICON) -ne [IntPtr]::Zero) { $found = $true; break }
        }
    } finally {
        [void][IconProbe]::FreeLibrary($h)
    }
    if (-not $found) { throw "exe 未嵌入图标资源 (RT_GROUP_ICON): $ExePath" }
    Write-Output "图标资源校验通过 (RT_GROUP_ICON): $ExePath"
    exit 0
}
if ($PngPath -eq '') { throw "缺少图标源文件: PngPath 未提供" }
if (-not (Test-Path -LiteralPath $PngPath)) { throw "缺少图标源文件: $PngPath" }

$src = [System.Drawing.Image]::FromFile($PngPath)
if ($src.Width -ne $src.Height) { $src.Dispose(); throw "图标源必须是正方形图片 (当前 $($src.Width)x$($src.Height))" }
$src.Dispose()

function New-BmpLayer {
    param([System.Drawing.Image]$Source, [int]$Size)
    $bmp = New-Object System.Drawing.Bitmap($Size, $Size, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
    $g.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality
    $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::HighQuality
    $g.CompositingQuality = [System.Drawing.Drawing2D.CompositingQuality]::HighQuality
    $g.Clear([System.Drawing.Color]::Transparent)
    $g.DrawImage($Source, 0, 0, $Size, $Size)
    $g.Dispose()
    return $bmp
}

$src = [System.Drawing.Image]::FromFile($PngPath)
$sizes = 16, 24, 32, 48, 64, 128, 256
$layers = @()
foreach ($s in $sizes) {
    $bmp = New-BmpLayer -Source $src -Size $s
    $ms = New-Object System.IO.MemoryStream
    $bmp.Save($ms, [System.Drawing.Imaging.ImageFormat]::Png)
    $bmp.Dispose()
    $layers += [pscustomobject]@{ Size = $s; Data = $ms.ToArray() }
    $ms.Dispose()
}
$src.Dispose()

$icoFile = Join-Path $env:TEMP ("app_icon_" + [Guid]::NewGuid().ToString('N') + ".ico")
$fs = [System.IO.File]::Create($icoFile)
$bw = New-Object System.IO.BinaryWriter($fs)
$bw.Write([UInt16]0)
$bw.Write([UInt16]1)
$bw.Write([UInt16]$layers.Count)
$offset = 6 + 16 * $layers.Count
foreach ($l in $layers) {
    $dim = if ($l.Size -ge 256) { 0 } else { $l.Size }
    $bw.Write([Byte]$dim)
    $bw.Write([Byte]$dim)
    $bw.Write([Byte]0)
    $bw.Write([Byte]0)
    $bw.Write([UInt16]1)
    $bw.Write([UInt16]32)
    $bw.Write([UInt32]$l.Data.Length)
    $bw.Write([UInt32]$offset)
    $offset += $l.Data.Length
}
foreach ($l in $layers) { $bw.Write($l.Data) }
$bw.Flush()
$bw.Dispose()
$fs.Dispose()

function New-GroupIcon {
    param($Layers)
    $ms2 = New-Object System.IO.MemoryStream
    $w2 = New-Object System.IO.BinaryWriter($ms2)
    $w2.Write([UInt16]0)
    $w2.Write([UInt16]1)
    $w2.Write([UInt16]$Layers.Count)
    $id = 1
    foreach ($l in $Layers) {
        $dim = if ($l.Size -ge 256) { 0 } else { $l.Size }
        $w2.Write([Byte]$dim)
        $w2.Write([Byte]$dim)
        $w2.Write([Byte]0)
        $w2.Write([Byte]0)
        $w2.Write([UInt16]1)
        $w2.Write([UInt16]32)
        $w2.Write([UInt32]$l.Data.Length)
        $w2.Write([UInt16]$id)
        $id++
    }
    $w2.Flush()
    $b = $ms2.ToArray()
    $w2.Dispose()
    $ms2.Dispose()
    return ,$b
}

if ($BackupDir -eq '') {
    $BackupDir = Join-Path (Split-Path -Parent $ExePath) 'archive'
}
if (-not (Test-Path -LiteralPath $BackupDir)) { New-Item -ItemType Directory -Path $BackupDir | Out-Null }
$stamp = Get-Date -Format 'yyyyMMdd_HHmmss'
$backup = Join-Path $BackupDir ((Split-Path -Leaf $ExePath) + ".$stamp.bak")
Copy-Item -LiteralPath $ExePath -Destination $backup -Force
Write-Output "已备份原始 exe -> $backup"

Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public static class IconRes {
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    public static extern IntPtr BeginUpdateResourceW(string pFileName, bool bDeleteExistingResources);
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    public static extern bool UpdateResourceW(IntPtr hUpdate, IntPtr lpType, IntPtr lpName, ushort wLanguage, IntPtr lpData, uint cbData);
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    public static extern bool EndUpdateResourceW(IntPtr hUpdate, bool fDiscard);
}
"@

$RT_ICON = [IntPtr]3
$RT_GROUP_ICON = [IntPtr]14
$LANG = [UInt16]0x0409

$h = [IconRes]::BeginUpdateResourceW($ExePath, $false)
if ($h -eq [IntPtr]::Zero) {
    throw "BeginUpdateResource 失败, Win32 错误码 $([Runtime.InteropServices.Marshal]::GetLastWin32Error()) (文件可能被占用)"
}
try {
    $id = 1
    foreach ($l in $layers) {
        $ptr = [Runtime.InteropServices.Marshal]::AllocHGlobal($l.Data.Length)
        [Runtime.InteropServices.Marshal]::Copy($l.Data, 0, $ptr, $l.Data.Length)
        $ok = [IconRes]::UpdateResourceW($h, $RT_ICON, [IntPtr]$id, $LANG, $ptr, [UInt32]$l.Data.Length)
        [Runtime.InteropServices.Marshal]::FreeHGlobal($ptr)
        if (-not $ok) { throw "写入 RT_ICON #$id 失败, 错误码 $([Runtime.InteropServices.Marshal]::GetLastWin32Error())" }
        $id++
    }
    $grpBytes = New-GroupIcon -Layers $layers
    $gptr = [Runtime.InteropServices.Marshal]::AllocHGlobal($grpBytes.Length)
    [Runtime.InteropServices.Marshal]::Copy($grpBytes, 0, $gptr, $grpBytes.Length)
    $ok = [IconRes]::UpdateResourceW($h, $RT_GROUP_ICON, [IntPtr]1, $LANG, $gptr, [UInt32]$grpBytes.Length)
    [Runtime.InteropServices.Marshal]::FreeHGlobal($gptr)
    if (-not $ok) { throw "写入 RT_GROUP_ICON 失败, 错误码 $([Runtime.InteropServices.Marshal]::GetLastWin32Error())" }
    if (-not [IconRes]::EndUpdateResourceW($h, $false)) {
        throw "EndUpdateResource 提交失败, 错误码 $([Runtime.InteropServices.Marshal]::GetLastWin32Error())"
    }
} catch {
    [IconRes]::EndUpdateResourceW($h, $true) | Out-Null
    throw
}
Write-Output "已写入图标资源: RT_ICON x$($layers.Count) + RT_GROUP_ICON #1"

$extracted = [System.Drawing.Icon]::ExtractAssociatedIcon($ExePath)
if ($extracted -eq $null) { throw "图标提取失败" }
$eb = $extracted.ToBitmap()
Write-Output "提取到的图标尺寸: $($eb.Width)x$($eb.Height)"
if ($eb.Width -ne 32 -or $eb.Height -ne 32) {
    $eb.Dispose(); $extracted.Dispose()
    throw "校验失败: 提取图标尺寸异常"
}
$eb.Dispose()
$extracted.Dispose()

if (Test-Path -LiteralPath $icoFile) { Remove-Item -LiteralPath $icoFile -Force }
Write-Output "图标注入成功"
