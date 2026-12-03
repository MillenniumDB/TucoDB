@echo off
setlocal

set "BASH_EXE="
if exist "%ProgramFiles%\Git\bin\bash.exe" (
    set "BASH_EXE=%ProgramFiles%\Git\bin\bash.exe"
) else if exist "%ProgramFiles(x86)%\Git\bin\bash.exe" (
    set "BASH_EXE=%ProgramFiles(x86)%\Git\bin\bash.exe"
) else if exist "%LOCALAPPDATA%\Programs\Git\bin\bash.exe" (
    set "BASH_EXE=%LOCALAPPDATA%\Programs\Git\bin\bash.exe"
) else (
    for /f "delims=" %%G in ('where git 2^>nul') do (
        if exist "%%~dpG..\bin\bash.exe" (
            set "BASH_EXE=%%~dpG..\bin\bash.exe"
            goto :found_bash
        )
    )
)

:found_bash
if not defined BASH_EXE (
    echo Error: Git Bash not found. Please install Git for Windows or run scripts/run-tests.sh in bash. >&2
    exit /b 1
)

"%BASH_EXE%" "%~dp0run-tests.sh" %*
exit /b %ERRORLEVEL%
