@echo off
setlocal EnableExtensions DisableDelayedExpansion
set "root=%~dp0"
set "base=Hy-MT2-1.8B-1.25Bit"
set "revision=3f2fe202e781633b8c0210a88e6961719e76213e"
set "expected=cc497fe8f033b52b3b8b00a7669e9661435432f9d4cd43f7ed24400c01507a93"
set "file=%base%.gguf"
set "verify="
if "%~1"=="" goto start
if /i not "%~1"=="--verify-only" exit /b 2
set "verify=1"
if not "%~2"=="" set "root=%~2"

:start
if not exist "%root%\tesseract50.dll" goto noruntime
if not exist "%root%\tessdata\" goto noruntime
set "folder=%root%\models\hunyuan-engine"
if not exist "%folder%\" (
    if defined verify goto missing
    mkdir "%folder%" || goto failure
)
pushd "%folder%" || goto failure
if exist "%file%" goto installed
if defined verify (
    popd
    goto missing
)
set "partial=%file%.%RANDOM%-%RANDOM%.partial"
if exist "%partial%" goto failed
echo Downloading %file% from Tencent on Hugging Face...
"%SystemRoot%\System32\curl.exe" --disable --fail --location --proto "=https" --proto-redir "=https" --retry 2 --output "%partial%" "https://huggingface.co/tencent/%base%-GGUF/resolve/%revision%/%file%"
if errorlevel 1 goto discard
call :check "%partial%"
if errorlevel 1 goto discard
rem Rename within the same directory. Never replace an existing destination.
ren "%partial%" "%file%" || goto discard
goto success

:installed
call :check "%file%"
if not errorlevel 1 goto success
echo Unexpected existing file. Move it aside before retrying.
goto failed

:check
"%SystemRoot%\System32\certutil.exe" -hashfile "%~1" SHA256 | "%SystemRoot%\System32\findstr.exe" /i /x /c:"%expected%" >nul
exit /b %errorlevel%

:success
echo Verified %file%
popd
if not defined verify pause
exit /b 0

:discard
if exist "%partial%" del /q "%partial%"
:failed
popd
goto failure
:noruntime
echo Extract the Windows archive before using this tool.
goto failure
:missing
echo Missing Compact model.
:failure
echo Model verification failed. See docs\models.md for manual recovery.
if not defined verify pause
exit /b 1
