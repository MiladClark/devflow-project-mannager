@echo off
REM ============================================================
REM  DevFlow Manager - one-click release build (Tauri / Rust)
REM  Builds devflow-netd + the NSIS installer and writes to .\release:
REM    DevFlow-Manager-Setup-<version>.exe, latest.yml,
REM    devflow-<version>-win-x64.zip, manifest*.json
REM
REM  Usage:
REM     build-release.bat
REM     build-release.bat --out-dir "D:\releases"
REM     build-release.bat --require-windivert
REM  Prerequisites: Rust (rustup), Node.js, `npm ci`,
REM  and `npm run fetch:windivert` for the network-control driver files.
REM ============================================================
setlocal
cd /d "%~dp0"

echo.
echo === Building DevFlow Manager release ===
echo.

call node scripts\package-tauri.mjs %*
set EXITCODE=%ERRORLEVEL%

echo.
if %EXITCODE% NEQ 0 (
  echo *** BUILD FAILED (exit code %EXITCODE%) ***
) else (
  echo *** BUILD COMPLETE ***
)
echo.
pause
exit /b %EXITCODE%
