@echo off
"%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe" -NoLogo -NoProfile -File "%~dp0scripts\Get-Model.ps1" -Version compact
if errorlevel 1 echo See README.md for manual download instructions.
pause
