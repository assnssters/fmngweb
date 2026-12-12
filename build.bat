@echo off
setlocal EnableExtensions DisableDelayedExpansion
if /i "%~1"=="--help" goto :usage
if /i "%~1"=="-h" goto :usage
if "%~1"=="/?" goto :usage
if not "%~2"=="" goto :usage_error
powershell.exe -NoLogo -NoProfile -ExecutionPolicy Bypass -File "%~dp0build-windows.ps1" %*
exit /b %errorlevel%

:usage_error
call :usage
exit /b 2

:usage
echo Usage: build.bat [rust-target]
echo Default: x86_64-pc-windows-gnu. Install only Rust; the script gets portable C tools automatically.
echo MSVC targets remain available when their compiler and SDK are already installed.
exit /b 0
