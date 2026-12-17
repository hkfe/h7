@echo off
rem Builds h7-server (release) and the TUI, and puts h7.exe,
rem h7-server.exe, the plugin install handler (h7pkg\) and the updater
rem (h7up\) in dist\. The cmd.exe twin of scripts/build.
rem
rem   scripts\build.cmd
rem
rem Needs cargo, and node with npm (the TUI's Bun comes from npm). Honours
rem CARGO_TARGET_DIR, and H7_DIST: another folder to put the build in
rem (install.py and h7 update use it).

setlocal
pushd "%~dp0.." || exit /b 1

cargo build --release -p h7-server || goto fail
if defined CARGO_TARGET_DIR (set "TARGET=%CARGO_TARGET_DIR%") else (set "TARGET=%CD%\target")

pushd tui || goto fail
call npm ci || goto fail_tui
call node_modules\.bin\bun run build || goto fail_tui
popd

if defined H7_DIST (set "DIST=%H7_DIST%") else (set "DIST=dist")
if not exist "%DIST%" mkdir "%DIST%" || goto fail
copy /y "%TARGET%\release\h7-server.exe" "%DIST%\h7-server.exe" >nul || goto fail
copy /y tui\dist\h7.exe "%DIST%\h7.exe" >nul || goto fail
for %%T in (h7pkg h7up) do (
    if exist "%DIST%\%%T" rmdir /s /q "%DIST%\%%T"
    mkdir "%DIST%\%%T" || goto fail
    copy /y tools\%%T\*.py "%DIST%\%%T\" >nul || goto fail
)
echo built %DIST%\h7.exe, %DIST%\h7-server.exe, %DIST%\h7pkg and %DIST%\h7up
popd
exit /b 0

:fail_tui
popd
:fail
popd
exit /b 1
