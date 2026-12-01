@echo off
setlocal EnableExtensions
cd /d "%~dp0"

rem Launch the newest packaged desktop EXE from dist\build or dist\release.
rem If that package is missing, build it with "pnpm package", then launch.
rem An existing package is started as-is and is not rebuilt.
rem Messages stay ASCII here. Cmd reads this file with the system code page,
rem so Chinese text in the file itself shows up garbled.

call :find_exe
if defined EXE goto :launch

call :zh "8FD8 6CA1 6709 6253 5305 597D 7684 684C 9762 7A0B 5E8F FF0C 6B63 5728 7F16 8BD1 5E76 6253 5305 3002"
call :zh "8FD9 4E00 6B65 53EF 80FD 8981 51E0 5206 949F FF0C 8BF7 7A0D 5019 3002"
where pnpm >nul 2>&1
if errorlevel 1 (
  call :zh "627E 4E0D 5230 20 70 6E 70 6D 3002 8BF7 5148 5B89 88C5 20 4E 6F 64 65 2E 6A 73 20 32 32 2B 20 548C 20 70 6E 70 6D 3002"
  pause
  exit /b 1
)
call pnpm package
if errorlevel 1 (
  call :zh "7F16 8BD1 5931 8D25 3002"
  pause
  exit /b 1
)

call :find_exe
if not defined EXE (
  call :zh "7F16 8BD1 5B8C 6210 FF0C 4F46 4ECD 7136 6CA1 6709 627E 5230 684C 9762 7A0B 5E8F 3002"
  pause
  exit /b 1
)

:launch
start "AI-Native CAD Studio" /D "%DIR%" "%EXE%"
exit /b 0

:find_exe
set "EXE="
set "DIR="
set "PACKAGE_EXE=ai-native-cad-v*-windows-x64\ai-native-cad-desktop.exe"
for /f "delims=" %%F in ('call "%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -Command "Get-ChildItem -File -Path 'dist\build\%PACKAGE_EXE%', 'dist\release\%PACKAGE_EXE%' -ErrorAction SilentlyContinue | Sort-Object LastWriteTimeUtc -Descending | Select-Object -First 1 | ForEach-Object { Resolve-Path -Relative -LiteralPath $_.FullName }"') do (
  set "DIR=%%~dpF."
  set "EXE=%%~fF"
)
exit /b 0

:zh
"%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -ExecutionPolicy Bypass -Command "Write-Host ((-split '%~1' | ForEach-Object { [char]([Convert]::ToInt32($_,16)) }) -join '')"
exit /b 0
