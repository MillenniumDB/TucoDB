@echo off
setlocal EnableDelayedExpansion

set "ROOT_DIR=%~dp0.."
if defined CARGO_TARGET_DIR (
    set "TARGET_DIR=%CARGO_TARGET_DIR%"
) else (
    set "TARGET_DIR=%ROOT_DIR%\target"
)

set "PROFILE=debug"
set "DO_BUILD=1"
set "FAILURES_ONLY=0"
set "SHOW_HELP=0"

call :scan_args %*

set "RUNNER_BIN=%TARGET_DIR%\%PROFILE%\run-integration-tests.exe"

if "%SHOW_HELP%"=="1" (
    if not exist "%RUNNER_BIN%" (
        call :build_runner_only
        if errorlevel 1 exit /b !ERRORLEVEL!
    )
    set "HUPALUDB_RUNNER_PREBUILT=1"
    "%RUNNER_BIN%" %*
    exit /b !ERRORLEVEL!
)

if "%DO_BUILD%"=="1" (
    set "BUILD_ARGS=build -p hupaludb -p run-integration-tests --bin hupaludb --bin run-integration-tests"
    if "%PROFILE%"=="release" set "BUILD_ARGS=!BUILD_ARGS! --release"
    if "%FAILURES_ONLY%"=="1" (
        set "BUILD_ARGS=!BUILD_ARGS! --quiet"
    ) else (
        echo Building hupaludb (%PROFILE%^)...
    )
    pushd "%ROOT_DIR%"
    cargo !BUILD_ARGS!
    set "BUILD_RC=!ERRORLEVEL!"
    popd
    if not "!BUILD_RC!"=="0" exit /b !BUILD_RC!
) else if not exist "%RUNNER_BIN%" (
    call :build_runner_only
    if errorlevel 1 exit /b !ERRORLEVEL!
)

if not exist "%RUNNER_BIN%" (
    echo Error: run-integration-tests.exe not found in %TARGET_DIR%\%PROFILE% >&2
    exit /b 1
)

set "HUPALUDB_RUNNER_PREBUILT=1"
"%RUNNER_BIN%" %*
exit /b !ERRORLEVEL!

:scan_args
if "%~1"=="" goto :eof
if "%~1"=="--release" set "PROFILE=release"
if "%~1"=="--no-build" set "DO_BUILD=0"
if "%~1"=="--failures-only" set "FAILURES_ONLY=1"
if "%~1"=="-q" set "FAILURES_ONLY=1"
if "%~1"=="-h" set "SHOW_HELP=1"
if "%~1"=="--help" set "SHOW_HELP=1"
shift
goto :scan_args

:build_runner_only
set "RUNNER_BUILD_ARGS=build --quiet -p run-integration-tests --bin run-integration-tests"
if "%PROFILE%"=="release" set "RUNNER_BUILD_ARGS=!RUNNER_BUILD_ARGS! --release"
pushd "%ROOT_DIR%"
cargo !RUNNER_BUILD_ARGS!
set "RUNNER_BUILD_RC=!ERRORLEVEL!"
popd
exit /b !RUNNER_BUILD_RC!
