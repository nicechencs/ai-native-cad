@echo off
setlocal EnableExtensions
pushd "%~dp0" || exit /b 1

"%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -File "scripts\build-windows.ps1"
set "BUILD_EXIT=%ERRORLEVEL%"
if "%BUILD_EXIT%"=="0" (
    echo Build complete. Output: "%CD%\dist\build"
) else (
    echo Build failed with exit code %BUILD_EXIT%.
)
popd
pause
exit /b %BUILD_EXIT%
