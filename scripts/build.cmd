@echo off
rem Builds h7-server (release) and the TUI, and puts h7.exe and
rem h7-server.exe in dist\. The cmd.exe twin of scripts/build.
rem
rem   scripts\build.cmd
rem
rem Needs cargo, and node with npm (the TUI's Bun comes from npm). Honours
rem CARGO_TARGET_DIR.

setlocal
pushd "%~dp0.." || exit /b 1

cargo build --release -p h7-server || goto fail
if defined CARGO_TARGET_DIR (set "TARGET=%CARGO_TARGET_DIR%") else (set "TARGET=%CD%\target")

pushd tui || goto fail
call npm ci || goto fail_tui
call node_modules\.bin\bun run build || goto fail_tui
popd

if not exist dist mkdir dist
copy /y "%TARGET%\release\h7-server.exe" dist\h7-server.exe >nul || goto fail
copy /y tui\dist\h7.exe dist\h7.exe >nul || goto fail
echo built dist\h7.exe and dist\h7-server.exe
popd
exit /b 0

:fail_tui
popd
:fail
popd
exit /b 1
