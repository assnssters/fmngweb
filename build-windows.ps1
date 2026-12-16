param([string]$Target = 'x86_64-pc-windows-gnu')

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

function Invoke-Checked {
    param([string]$Program, [string[]]$Arguments)
    & $Program @Arguments
    if ($LASTEXITCODE -ne 0) { throw "$Program failed with exit code $LASTEXITCODE" }
}

function Get-PortableArchive {
    param(
        [string]$Name, [string]$Url, [string]$ExpectedHash,
        [string]$DirectoryName, [string]$ArchiveRoot, [string[]]$RequiredFiles
    )
    $cacheParent = $env:LOCALAPPDATA
    if (-not $cacheParent) { $cacheParent = [IO.Path]::GetTempPath() }
    $cacheRoot = Join-Path $cacheParent 'WinMNG\toolchains'
    $toolRoot = Join-Path $cacheRoot $DirectoryName
    $marker = Join-Path $toolRoot '.winmng-archive-sha256'
    $complete = $true
    foreach ($file in $RequiredFiles) {
        if (-not (Test-Path -LiteralPath (Join-Path $toolRoot $file) -PathType Leaf)) { $complete = $false }
    }
    if ($complete -and (Test-Path -LiteralPath $marker -PathType Leaf) -and
        ((Get-Content -LiteralPath $marker -Raw).Trim() -eq $ExpectedHash)) {
        return $toolRoot
    }
    New-Item -ItemType Directory -Path $cacheRoot -Force | Out-Null
    $staging = Join-Path $cacheRoot ('.download-' + [Guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Path $staging | Out-Null
    try {
        $archive = Join-Path $staging 'toolchain.zip'
        Write-Host "Downloading portable $Name (first build only; no administrator access needed)..."
        [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
        $ProgressPreference = 'SilentlyContinue'
        Invoke-WebRequest -UseBasicParsing -Uri $Url -OutFile $archive
        # Windows PowerShell launched from pwsh can inherit a module path
        # without Get-FileHash or Expand-Archive. Use the built-in .NET APIs
        # so the first build also works in that environment.
        $sha256 = [Security.Cryptography.SHA256]::Create()
        $archiveStream = $null
        try {
            $archiveStream = [IO.File]::OpenRead($archive)
            $archiveHash = [BitConverter]::ToString($sha256.ComputeHash($archiveStream)).Replace('-', '').ToLowerInvariant()
        } finally {
            if ($null -ne $archiveStream) { $archiveStream.Dispose() }
            $sha256.Dispose()
        }
        if ($archiveHash -ne $ExpectedHash) {
            throw "Portable $Name checksum does not match. Retry the build."
        }
        Add-Type -AssemblyName System.IO.Compression.FileSystem
        $unpacked = Join-Path $staging 'unpacked'
        [IO.Compression.ZipFile]::ExtractToDirectory($archive, $unpacked)
        $extracted = $unpacked
        if ($ArchiveRoot) { $extracted = Join-Path $unpacked $ArchiveRoot }
        foreach ($file in $RequiredFiles) {
            if (-not (Test-Path -LiteralPath (Join-Path $extracted $file) -PathType Leaf)) {
                throw "Portable $Name archive is incomplete (missing $file)."
            }
        }
        Set-Content -LiteralPath (Join-Path $extracted '.winmng-archive-sha256') -Value $ExpectedHash -Encoding ASCII
        if (Test-Path -LiteralPath $toolRoot) { Remove-Item -LiteralPath $toolRoot -Recurse -Force }
        Move-Item -LiteralPath $extracted -Destination $toolRoot
    } finally {
        Remove-Item -LiteralPath $staging -Recurse -Force -ErrorAction SilentlyContinue
    }
    return $toolRoot
}

function Get-PortableCompiler {
    # Rust's bundled MinGW GCC is a linker only; ring and TurboJPEG need C.
    $version = '20261202'
    $archiveName = "llvm-mingw-$version-msvcrt-x86_64"
    return Get-PortableArchive -Name "LLVM-MinGW $version" `
        -Url "https://github.com/mstorsjo/llvm-mingw/releases/download/$version/$archiveName.zip" `
        -ExpectedHash '219905f2c98865da365239f7948b68bc5d2be7967d0ec5305f0add97a874a096' `
        -DirectoryName $archiveName -ArchiveRoot $archiveName `
        -RequiredFiles @('bin\x86_64-w64-mingw32-clang.exe', 'bin\x86_64-w64-mingw32-clang++.exe', 'bin\llvm-ar.exe', 'bin\dlltool.exe')
}

function Initialize-NativeBuildTools {
    $nativeArm64 = $env:PROCESSOR_ARCHITECTURE -eq 'ARM64' -or $env:PROCESSOR_ARCHITEW6432 -eq 'ARM64'
    if ($Target -eq 'aarch64-pc-windows-msvc') {
        # libjpeg-turbo's NEON implementation needs Clang's ARM intrinsics.
        $clangClName = $env:CC_aarch64_pc_windows_msvc
        if (-not $clangClName) { $clangClName = 'clang-cl' }
        $clangCl = Get-Command $clangClName -ErrorAction SilentlyContinue
        if (-not $clangCl -and $env:ProgramFiles) {
            $clangCl = Get-Command (Join-Path $env:ProgramFiles 'LLVM\bin\clang-cl.exe') -ErrorAction SilentlyContinue
        }
        if (-not $clangCl) { throw 'Windows ARM64 SIMD requires LLVM clang-cl and the matching MSVC compiler/SDK. Install LLVM or add clang-cl to PATH.' }
        $env:CC_aarch64_pc_windows_msvc = $clangCl.Source
        $env:CXX_aarch64_pc_windows_msvc = $clangCl.Source
    }
    # Official Kitware SHA-256 manifest:
    # https://github.com/Kitware/CMake/releases/download/v3.31.8/cmake-3.31.8-SHA-256.txt
    if (-not (Get-Command cmake -ErrorAction SilentlyContinue)) {
        $cmakeArch = 'x86_64'
        $cmakeHash = '81aa9964dbabd71fe02e7ec50472fd3ad56138c49944515ece9001efbff8d719'
        if ($nativeArm64) {
            $cmakeArch = 'arm64'
            $cmakeHash = 'd37ca89ec60aece080664ee936f7aaffdfdbde0a201b165c45ecfaf68a4c1fa9'
        }
        $cmakeName = "cmake-3.31.8-windows-$cmakeArch"
        $cmakeRoot = Get-PortableArchive -Name 'CMake 3.31.8' `
            -Url "https://github.com/Kitware/CMake/releases/download/v3.31.8/$cmakeName.zip" `
            -ExpectedHash $cmakeHash -DirectoryName $cmakeName -ArchiveRoot $cmakeName `
            -RequiredFiles @('bin\cmake.exe', 'share\cmake-3.31\Modules\CMake.cmake')
        $env:PATH = (Join-Path $cmakeRoot 'bin') + [IO.Path]::PathSeparator + $env:PATH
    }
    if ($Target -like 'x86_64-*' -and -not (Get-Command nasm -ErrorAction SilentlyContinue)) {
        # Hash of the ZIP from nasm.us, also recorded by Scoop Main at
        # 362b99166f2c5e327aa3439dadbc79f639f96bf3/bucket/nasm.json.
        $nasmRoot = Get-PortableArchive -Name 'NASM 2.16.03' `
            -Url 'https://www.nasm.us/pub/nasm/releasebuilds/2.16.03/win64/nasm-2.16.03-win64.zip' `
            -ExpectedHash '3ee4782247bcb874378d02f7eab4e294a84d3d15f3f6ee2de2f47a46aa7226e6' `
            -DirectoryName 'nasm-2.16.03-win64' -ArchiveRoot 'nasm-2.16.03' -RequiredFiles @('nasm.exe')
        $env:PATH = $nasmRoot + [IO.Path]::PathSeparator + $env:PATH
    }
    if ($Target -in @('x86_64-pc-windows-gnu', 'aarch64-pc-windows-msvc')) {
        # LLVM-MinGW has no make; ARM64 needs CMake to use clang-cl rather
        # than the Visual Studio generator's default cl compiler.
        # Hash: https://api.github.com/repos/ninja-build/ninja/releases/tags/v1.13.1
        if (-not (Get-Command ninja -ErrorAction SilentlyContinue)) {
            $ninjaName = 'ninja-win'
            $ninjaHash = '26a40fa8595694dec2fad4911e62d29e10525d2133c9a4230b66397774ae25bf'
            if ($nativeArm64) {
                $ninjaName = 'ninja-winarm64'
                $ninjaHash = 'fb959b674970e36a7c9a23191524b80fb5298fc71fc98bfa42456bcc0a8dfb2f'
            }
            $ninjaRoot = Get-PortableArchive -Name 'Ninja 1.13.1' `
                -Url "https://github.com/ninja-build/ninja/releases/download/v1.13.1/$ninjaName.zip" `
                -ExpectedHash $ninjaHash -DirectoryName "$ninjaName-1.13.1" -RequiredFiles @('ninja.exe')
            $env:PATH = $ninjaRoot + [IO.Path]::PathSeparator + $env:PATH
        }
        if ($Target -eq 'x86_64-pc-windows-gnu') { $env:CMAKE_GENERATOR_x86_64_pc_windows_gnu = 'Ninja' }
        else { $env:CMAKE_GENERATOR_aarch64_pc_windows_msvc = 'Ninja' }
    }
}

try {
    if ($args.Count -gt 0) { throw 'Usage: build.bat [x86_64-pc-windows-gnu | x86_64-pc-windows-msvc | aarch64-pc-windows-msvc]' }
    if ($Target -notin @('x86_64-pc-windows-gnu', 'x86_64-pc-windows-msvc', 'aarch64-pc-windows-msvc')) {
        throw "Unsupported Windows target: $Target"
    }
    if (-not (Get-Command rustup -ErrorAction SilentlyContinue)) { throw 'Install Rust with rustup, then open a new Command Prompt and run build.bat.' }
    if ($env:CARGO_ENCODED_RUSTFLAGS) { throw 'Unset CARGO_ENCODED_RUSTFLAGS before this build; it overrides RUSTFLAGS.' }
    Set-Location -LiteralPath $PSScriptRoot
    $env:RUSTFLAGS = ($env:RUSTFLAGS + ' -C target-feature=+crt-static').Trim()
    $buildDir = $env:CARGO_TARGET_DIR
    if (-not $buildDir) { $buildDir = 'target' }
    $buildArgs = @('build', '--release', '--locked', '--bin', 'winmng', '--target', $Target, '--target-dir', $buildDir)
    Initialize-NativeBuildTools
    if ($Target -eq 'x86_64-pc-windows-gnu') {
        $toolchain = 'stable-x86_64-pc-windows-gnu'
        $installed = & rustup toolchain list
        if ($LASTEXITCODE -ne 0) { throw 'Cannot list the installed Rust toolchains.' }
        if (-not ($installed -match '^stable-x86_64-pc-windows-gnu(?:\s|$)')) {
            Invoke-Checked rustup @('toolchain', 'install', $toolchain, '--profile', 'minimal')
        }
        $compilerRoot = Get-PortableCompiler
        # rustc invokes dlltool.exe for raw-dylib imports in windows-sys.
        # Expose the verified portable tools only to this build process.
        $env:PATH = (Join-Path $compilerRoot 'bin') + [IO.Path]::PathSeparator + $env:PATH
        $sysroot = (& rustup run $toolchain rustc --print sysroot | Out-String).Trim()
        if ($LASTEXITCODE -ne 0) { throw 'Cannot locate the Rust GNU sysroot.' }
        $linker = Join-Path $sysroot 'lib\rustlib\x86_64-pc-windows-gnu\bin\self-contained\x86_64-w64-mingw32-gcc.exe'
        if (-not (Test-Path -LiteralPath $linker)) { throw 'The Rust GNU toolchain is missing its rust-mingw linker component.' }
        $env:CC_x86_64_pc_windows_gnu = Join-Path $compilerRoot 'bin\x86_64-w64-mingw32-clang.exe'
        $env:CXX_x86_64_pc_windows_gnu = Join-Path $compilerRoot 'bin\x86_64-w64-mingw32-clang++.exe'
        $env:AR_x86_64_pc_windows_gnu = Join-Path $compilerRoot 'bin\llvm-ar.exe'
        # cmake-rs does not pass CMAKE_C_COMPILER for native Windows GNU.
        # CMake reads CC/CXX itself; quote paths that contain spaces.
        $env:CC = '"' + $env:CC_x86_64_pc_windows_gnu.Replace('\', '/') + '"'
        $env:CXX = '"' + $env:CXX_x86_64_pc_windows_gnu.Replace('\', '/') + '"'
        $env:CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER = $linker
        $env:RUSTFLAGS += ' -C link-self-contained=yes'
        # rust-mingw ships common import libraries, but not every Windows API
        # used by the manager (for example wtsapi32). Keep Rust's GCC runtime
        # libraries first and add the portable SDK libraries as a fallback.
        $nativeLibraries = Join-Path $compilerRoot 'x86_64-w64-mingw32\lib'
        if ($env:LIBRARY_PATH) { $env:LIBRARY_PATH = $nativeLibraries + ';' + $env:LIBRARY_PATH }
        else { $env:LIBRARY_PATH = $nativeLibraries }
        Write-Host "Building release for $Target with Rust GNU and cached portable C compiler..."
        Invoke-Checked rustup (@('run', $toolchain, 'cargo') + $buildArgs)
    } else {
        # Keep the existing MSVC option for installations that already have a
        # matching SDK/compiler, including the four-target release workflow.
        Write-Host "Building release for $Target with your existing MSVC tools..."
        Invoke-Checked cargo $buildArgs
    }
    $binary = Join-Path $buildDir "$Target\release\winmng.exe"
    Copy-Item -LiteralPath $binary -Destination (Join-Path $PSScriptRoot 'winmng.exe') -Force
    Write-Host "Built: $(Join-Path $PSScriptRoot 'winmng.exe')"
} catch {
    [Console]::Error.WriteLine($_.Exception.Message)
    exit 1
}
