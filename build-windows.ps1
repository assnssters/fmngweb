param([string]$Target = 'x86_64-pc-windows-gnu')

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

function Invoke-Checked {
    param([string]$Program, [string[]]$Arguments)
    & $Program @Arguments
    if ($LASTEXITCODE -ne 0) { throw "$Program failed with exit code $LASTEXITCODE" }
}

function Get-PortableCompiler {
    # ring contains C code. Rust's bundled MinGW GCC is a linker only, so use
    # a checksum-pinned compiler cache without installing system-wide tools.
    $version = '20261202'
    $archiveName = "llvm-mingw-$version-msvcrt-x86_64"
    $expectedHash = '219905f2c98865da365239f7948b68bc5d2be7967d0ec5305f0add97a874a096'
    $cacheParent = $env:LOCALAPPDATA
    if (-not $cacheParent) { $cacheParent = [IO.Path]::GetTempPath() }
    $cacheRoot = Join-Path $cacheParent 'WinMNG\toolchains'
    $compilerRoot = Join-Path $cacheRoot $archiveName
    $marker = Join-Path $compilerRoot '.winmng-archive-sha256'
    $compiler = Join-Path $compilerRoot 'bin\x86_64-w64-mingw32-clang.exe'
    $archiver = Join-Path $compilerRoot 'bin\llvm-ar.exe'
    $dlltool = Join-Path $compilerRoot 'bin\dlltool.exe'
    if ((Test-Path -LiteralPath $compiler) -and (Test-Path -LiteralPath $archiver) -and
        (Test-Path -LiteralPath $dlltool) -and
        (Test-Path -LiteralPath $marker) -and ((Get-Content -LiteralPath $marker -Raw).Trim() -eq $expectedHash)) {
        return $compilerRoot
    }
    New-Item -ItemType Directory -Path $cacheRoot -Force | Out-Null
    $staging = Join-Path $cacheRoot ('.download-' + [Guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Path $staging | Out-Null
    try {
        $archive = Join-Path $staging 'toolchain.zip'
        Write-Host "Downloading portable LLVM-MinGW $version (first build only; no administrator access needed)..."
        [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
        $ProgressPreference = 'SilentlyContinue'
        Invoke-WebRequest -UseBasicParsing -Uri "https://github.com/mstorsjo/llvm-mingw/releases/download/$version/$archiveName.zip" -OutFile $archive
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
        if ($archiveHash -ne $expectedHash) {
            throw 'Portable compiler checksum does not match. Remove the download and retry.'
        }
        Add-Type -AssemblyName System.IO.Compression.FileSystem
        [IO.Compression.ZipFile]::ExtractToDirectory($archive, $staging)
        $extracted = Join-Path $staging $archiveName
        if (-not (Test-Path -LiteralPath (Join-Path $extracted 'bin\x86_64-w64-mingw32-clang.exe'))) {
            throw 'Portable compiler archive is incomplete.'
        }
        Set-Content -LiteralPath (Join-Path $extracted '.winmng-archive-sha256') -Value $expectedHash -Encoding ASCII
        if (Test-Path -LiteralPath $compilerRoot) { Remove-Item -LiteralPath $compilerRoot -Recurse -Force }
        Move-Item -LiteralPath $extracted -Destination $compilerRoot
    } finally {
        Remove-Item -LiteralPath $staging -Recurse -Force -ErrorAction SilentlyContinue
    }
    return $compilerRoot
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
        $env:AR_x86_64_pc_windows_gnu = Join-Path $compilerRoot 'bin\llvm-ar.exe'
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
