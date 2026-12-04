@echo off
setlocal
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~dp0one-click-build.ps1" -Version 0.2.0 -Launch
if errorlevel 1 (
    echo.
    echo [FAILED] Build or verification failed. Review errors above.
    pause
    exit /b 1
)
echo.
echo [DONE] Release build complete and Oxidite Console launched.
pause
