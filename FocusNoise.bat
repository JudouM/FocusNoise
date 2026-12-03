@echo off
cd /d "%~dp0"

where pythonw >nul 2>&1
if %ERRORLEVEL% EQU 0 (
    start "" pythonw server.py
    exit /b 0
)

where python >nul 2>&1
if %ERRORLEVEL% EQU 0 (
    python server.py
    exit /b %ERRORLEVEL%
)

echo [ERROR] Python not found.
pause
exit /b 1
