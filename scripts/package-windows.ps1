<#
.SYNOPSIS
    打包 Melody Alpha 的 Windows x86_64 便携版（目录 + zip），并打印体积与 SHA-256。

.DESCRIPTION
    与 scripts/bundle-macos.sh 对称的一键脚本，只做「构建 → 组装 → 压缩 → 校验」：

      1. cargo build（默认 release，可用 -Profile debug 快速调试）
      2. 组装 target/bundle/melody-alpha-windows-x86_64/
         （melody-app.exe、assets/mock-appcast.json、README-WINDOWS.txt）
      3. Compress-Archive 生成 target/bundle/melody-alpha-windows-x86_64.zip
      4. 校验 zip 内容完整性，打印 .exe 精确字节数、.zip 体积与两者的 SHA-256

    本卡不引入签名（Windows 侧后续接 signtool / Velopack），因此产物在首次运行时会
    触发 SmartScreen 提示，README-WINDOWS.txt 里已写明绕行方式。

    兼容 PowerShell 7 与 Windows PowerShell 5.1：
      - 不使用 `??` / `-AdditionalChildPath` / 三目运算符等 7.x 语法；
      - 中文文案依赖 UTF-8 BOM：Windows PowerShell 5.1 只按 ANSI 解析无 BOM 的脚本，
        去掉 BOM 会让所有中文提示变成乱码（文件必须保持 UTF-8 with BOM）。

.PARAMETER Profile
    构建配置：release（默认，隐藏控制台窗口 + LTO 瘦身）或 debug（保留终端日志）。

.PARAMETER SkipBuild
    跳过 cargo build，复用 target\<Profile>\melody-app.exe（CI 里已构建过时用）。

.EXAMPLE
    pwsh -File scripts/package-windows.ps1

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File scripts\package-windows.ps1 -Profile debug -SkipBuild
#>
[CmdletBinding()]
param(
    [ValidateSet("release", "debug")]
    [string]$Profile = "release",

    [switch]$SkipBuild,

    [switch]$Velopack
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"
# Compress-Archive 的进度条在 CI 日志里只会刷屏。
$ProgressPreference = "SilentlyContinue"

function Write-Step {
    param([Parameter(Mandatory = $true)][string]$Message)
    Write-Host "==> $Message"
}

function Format-MiB {
    param([Parameter(Mandatory = $true)][long]$Bytes)
    return ("{0:N2} MiB" -f ($Bytes / 1MB))
}

# ---------------------------------------------------------------------------
# 0. 环境与路径
# ---------------------------------------------------------------------------
if ($env:OS -ne "Windows_NT") {
    throw "package-windows.ps1 只能在 Windows 上运行（当前系统：$([System.Environment]::OSVersion.VersionString)）。macOS 请改用 ./scripts/bundle-macos.sh。"
}

$ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$RootDir = Split-Path -Parent $ScriptDir
$TargetDir = Join-Path $RootDir "target"
$BundleRoot = Join-Path $TargetDir "bundle"
$BundleName = "melody-alpha-windows-x86_64"
$BundleDir = Join-Path $BundleRoot $BundleName
$ZipPath = Join-Path $BundleRoot "$BundleName.zip"
$BinaryName = "melody-app.exe"
$BridgeName = "melody-mcp-bridge.exe"
$ExePath = Join-Path (Join-Path $TargetDir $Profile) $BinaryName
$BridgeExePath = Join-Path (Join-Path $TargetDir $Profile) $BridgeName
$AssetsSource = Join-Path $RootDir "assets/mock-appcast.json"

# 与 bundle-macos.sh 同源：从根 Cargo.toml 的 [workspace.package] version 取版本号。
$Version = "0.0.0"
$VersionMatch = Select-String -LiteralPath (Join-Path $RootDir "Cargo.toml") -Pattern '^version\s*=\s*"([^"]+)"' |
    Select-Object -First 1
if ($null -ne $VersionMatch) {
    $Version = $VersionMatch.Matches[0].Groups[1].Value
}

# 目标三元组用于 README；rustc 不可用时回退到 CI 的默认宿主。
$HostTriple = "x86_64-pc-windows-msvc"
$Rustc = Get-Command rustc -ErrorAction SilentlyContinue
if ($null -ne $Rustc) {
    $HostLine = & rustc -vV 2>$null | Select-String -Pattern '^host:\s*(\S+)' | Select-Object -First 1
    if ($null -ne $HostLine) {
        $HostTriple = $HostLine.Matches[0].Groups[1].Value
    }
}

Write-Step "构建配置：$Profile（版本 $Version，目标三元组 $HostTriple）"

# ---------------------------------------------------------------------------
# 1. 构建
# ---------------------------------------------------------------------------
if ($SkipBuild) {
    Write-Step "跳过构建（-SkipBuild），复用 $ExePath"
} else {
    $CargoArgs = @("build", "-p", "melody-app", "-p", "melody-mcp-bridge")
    if ($Profile -eq "release") {
        $CargoArgs += "--release"
    }
    if ($Velopack) {
        $CargoArgs += @("--features", "melody-app/updater-velopack")
        Write-Step "构建 melody-app 与 melody-mcp-bridge（$Profile，启用 Velopack）"
    } else {
        Write-Step "构建 melody-app 与 melody-mcp-bridge（$Profile）"
    }
    # 无论从哪个目录调用脚本，cargo 都必须以仓库根目录为工作目录。
    Push-Location -LiteralPath $RootDir
    try {
        & cargo @CargoArgs
        $BuildExitCode = $LASTEXITCODE
    } finally {
        Pop-Location
    }
    if ($BuildExitCode -ne 0) {
        throw "cargo build 失败（exit code $BuildExitCode）"
    }
}

if (-not (Test-Path -LiteralPath $ExePath -PathType Leaf)) {
    throw "找不到可执行文件 $ExePath（去掉 -SkipBuild 重新构建，或确认 -Profile 与构建产物一致）"
}
if (-not (Test-Path -LiteralPath $BridgeExePath -PathType Leaf)) {
    throw "找不到 MCP 桥可执行文件 $BridgeExePath（去掉 -SkipBuild 重新构建）"
}

# PE 头（'MZ'）校验：防止把非 Windows 产物（例如本机 macOS 二进制）误装进 zip。
$ExeStream = [System.IO.File]::OpenRead($ExePath)
try {
    $Header = New-Object byte[] 2
    $HeaderRead = $ExeStream.Read($Header, 0, 2)
} finally {
    $ExeStream.Dispose()
}
if ($HeaderRead -ne 2 -or $Header[0] -ne 0x4D -or $Header[1] -ne 0x5A) {
    throw "$ExePath 不是有效的 Windows PE 可执行文件（缺少 MZ 头），请确认在 Windows 上构建"
}

# ---------------------------------------------------------------------------
# 2. 组装输出目录
# ---------------------------------------------------------------------------
Write-Step "组装 $BundleName"
if (Test-Path -LiteralPath $BundleDir) {
    Remove-Item -LiteralPath $BundleDir -Recurse -Force
}
New-Item -ItemType Directory -Path $BundleDir -Force | Out-Null

Copy-Item -LiteralPath $ExePath -Destination (Join-Path $BundleDir $BinaryName) -Force
Copy-Item -LiteralPath $BridgeExePath -Destination (Join-Path $BundleDir $BridgeName) -Force

# Mock 更新 Feed：与 macOS 侧一致随包附带，方便「关于 → 检查更新」离线走完整状态机。
# 程序默认读取 exe 同目录与 exe/../Resources，也可以用 MELODY_MOCK_APPCAST 指向本文件。
if (-not (Test-Path -LiteralPath $AssetsSource -PathType Leaf)) {
    throw "缺少 Mock Appcast 源文件 $AssetsSource"
}
$BundleAssetsDir = Join-Path $BundleDir "assets"
New-Item -ItemType Directory -Path $BundleAssetsDir -Force | Out-Null
Copy-Item -LiteralPath $AssetsSource -Destination (Join-Path $BundleAssetsDir "mock-appcast.json") -Force

$GeneratedAt = (Get-Date).ToString("yyyy-MM-dd HH:mm:ss")
$Readme = @"
Melody Alpha（Windows 便携版）
==============================

版本：$Version（$Profile 构建）
架构：$HostTriple
打包时间：$GeneratedAt

运行方式
--------
1. 双击 melody-app.exe 即可启动；Release 构建不会弹出黑色控制台窗口。
2. 首次运行可能被 SmartScreen 拦截（本地构建未做代码签名）：点「更多信息」→
   「仍要运行」即可。
3. 程序不需要安装，整目录拷贝到任意位置都能运行。

目录内容
--------
- melody-app.exe            主程序
- melody-mcp-bridge.exe     插件能力的 stdio MCP 转发桥（由主程序自动启动）
- assets\mock-appcast.json   离线更新 Feed 样例（「关于 → 检查更新」可走完
                            Checking → Available → Downloading → ReadyToRestart）
- README-WINDOWS.txt        本说明

想让「检查更新」读取随包的这份 Feed（而不是编译进程序的同内容副本）时，先在
命令行里设置环境变量再启动：

    set MELODY_MOCK_APPCAST=%CD%\assets\mock-appcast.json
    melody-app.exe

快捷键
------
- Ctrl+K  全局命令面板（覆盖全部 8 个设置页）
- Ctrl+B  折叠 / 展开侧栏
其余快捷键见「设置 → 快捷键」；Windows 上一律用 Ctrl 代替 macOS 的 ⌘。

配置与卸载
----------
- 配置目录：%APPDATA%\Melody\melody-alpha（config.json / 主题 / 窗口几何）
- 卸载：删除本目录即可；如需彻底清理，再删除上面的配置目录。
  也可用配置目录环境变量 MELODY_CONFIG_DIR 指向别处做隔离测试。

问题反馈
--------
体积、SHA-256 与本次构建参数已打印在打包日志末尾，反馈时请一并附上。
"@ + "`n"
# 固定 UTF-8 无 BOM：Windows PowerShell 5.1 的 `Set-Content -Encoding UTF8` 会写 BOM，
# .NET 调用在两个版本上行为一致。
$Utf8NoBom = New-Object System.Text.UTF8Encoding($false)
[System.IO.File]::WriteAllText((Join-Path $BundleDir "README-WINDOWS.txt"), $Readme, $Utf8NoBom)

# ---------------------------------------------------------------------------
# 3. 压缩
# ---------------------------------------------------------------------------
Write-Step "压缩为 $BundleName.zip"
if (Test-Path -LiteralPath $ZipPath) {
    # Compress-Archive -Force 在覆盖已有 zip 时会因条目残留报错，先删干净。
    Remove-Item -LiteralPath $ZipPath -Force
}
Compress-Archive -Path $BundleDir -DestinationPath $ZipPath -CompressionLevel Optimal
if (-not (Test-Path -LiteralPath $ZipPath -PathType Leaf)) {
    throw "压缩失败：未生成 $ZipPath"
}

# ---------------------------------------------------------------------------
# 4. 校验 zip 内容
# ---------------------------------------------------------------------------
Write-Step "校验 zip 内容"
Add-Type -AssemblyName System.IO.Compression.FileSystem
$Archive = [System.IO.Compression.ZipFile]::OpenRead($ZipPath)
try {
    $EntryNames = @($Archive.Entries | ForEach-Object { $_.FullName })
} finally {
    $Archive.Dispose()
}

$RequiredEntries = @($BinaryName, $BridgeName, "README-WINDOWS.txt", "assets/mock-appcast.json")
$MissingEntries = @()
foreach ($Relative in $RequiredEntries) {
    # Compress-Archive 会把顶层目录一起打包，且条目分隔符固定为正斜杠。
    $Expected = "$BundleName/" + ($Relative -replace '\\', '/')
    if ($EntryNames -notcontains $Expected) {
        $MissingEntries += $Expected
    }
}
if ($MissingEntries.Count -gt 0) {
    throw "zip 缺少条目：$($MissingEntries -join ', ')"
}

# ---------------------------------------------------------------------------
# 5. 体积与校验和
# ---------------------------------------------------------------------------
$ExeBytes = (Get-Item -LiteralPath $ExePath).Length
$BundledExeBytes = (Get-Item -LiteralPath (Join-Path $BundleDir $BinaryName)).Length
if ($ExeBytes -ne $BundledExeBytes) {
    throw "拷贝后可执行文件大小不一致（$ExeBytes vs $BundledExeBytes bytes）"
}

$BundledBridgeBytes = (Get-Item -LiteralPath (Join-Path $BundleDir $BridgeName)).Length
$BundleBytes = (Get-ChildItem -LiteralPath $BundleDir -Recurse -File |
    Measure-Object -Property Length -Sum).Sum
$ZipBytes = (Get-Item -LiteralPath $ZipPath).Length
$ExeHash = (Get-FileHash -LiteralPath (Join-Path $BundleDir $BinaryName) -Algorithm SHA256).Hash
$ZipHash = (Get-FileHash -LiteralPath $ZipPath -Algorithm SHA256).Hash

if ($ZipBytes -gt $BundleBytes) {
    Write-Warning ".zip（$ZipBytes B）比未压缩目录（$BundleBytes B）更大，压缩收益为负。"
}

Write-Host ""
Write-Host "==> 产物体积"
# 不用 -f 对齐：中文标签与 31 字符的 zip 文件名宽度不同，逐行打印更稳。
Write-Host ("    melody-app.exe: {0:N0} bytes（{1}）" -f $ExeBytes, (Format-MiB -Bytes $ExeBytes))
Write-Host ("    melody-mcp-bridge.exe: {0:N0} bytes（{1}）" -f $BundledBridgeBytes, (Format-MiB -Bytes $BundledBridgeBytes))
Write-Host ("    bundle 目录: {0:N0} bytes（{1}）" -f [long]$BundleBytes, (Format-MiB -Bytes ([long]$BundleBytes)))
Write-Host ("    zip 包: {0:N0} bytes（{1}）" -f $ZipBytes, (Format-MiB -Bytes $ZipBytes))
Write-Host ("    压缩后节省: {0:N1}%" -f (100 * (1 - ($ZipBytes / [double]$BundleBytes))))
Write-Host ""
Write-Host "==> 校验和（SHA-256）"
Write-Host "    melody-app.exe: $ExeHash"
Write-Host "    $BundleName.zip: $ZipHash"
Write-Host ""
Write-Host "✅ 打包完成：$ZipPath（$Profile 构建，$($EntryNames.Count) 个条目）"
Write-Host "   供 Windows 真机实测：解压后双击 melody-app.exe"
Write-Host "   体积与 SHA-256 可与上一次打包（或 CI 日志）直接对比，盯住回归"
