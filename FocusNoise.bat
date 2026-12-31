@echo off
if "%~1"=="" (
    start "" "%~dp0FocusNoise.exe"
) else (
    "%~dp0FocusNoise.exe" %*
)
