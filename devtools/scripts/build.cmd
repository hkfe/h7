@echo off
rem Builds h7-server (release) and the TUI, and puts h7.exe,
rem h7-server.exe, the plugin install handler (h7pkg\) and the updater
rem (h7up\) in dist\, with fake-claude.exe and its scenarios\ for
rem `h7 plugin play`. The cmd.exe twin of devtools/scripts/build.
rem
rem   devtools\scripts\build.cmd
rem
rem Needs cargo, and node with npm (the TUI's Bun comes from npm). Honours
rem CARGO_TARGET_DIR, and H7_DIST: another folder to put the build in
rem (install.py and h7 update use it).

setlocal
pushd "%~dp0..\.." || exit /b 1

rem Where cargo puts h7-server, said rather than guessed: --target-dir and
rem --target win over CARGO_BUILD_TARGET_DIR and a .cargo\config.toml's
rem build.target-dir or build.target. --locked: a Cargo.lock that does not
rem match Cargo.toml is an error, not a change to the clone.
if defined CARGO_TARGET_DIR (set "TARGET=%CARGO_TARGET_DIR%") else (set "TARGET=%CD%\target")
set "HOST="
for /f "tokens=2" %%H in ('rustc -vV ^| findstr /b /c:"host:"') do set "HOST=%%H"
if not defined HOST (
    echo devtools\scripts\build.cmd: rustc -vV names no host 1>&2
    goto fail
)
cargo build --locked --release -p h7-server -p fake-claude --target %HOST% --target-dir "%TARGET%" || goto fail

pushd clients\tui || goto fail
rem Bun and TypeScript are dev dependencies, and Bun's install script puts
rem its binary in place: whatever the user's npm config says.
call npm ci --include=dev --ignore-scripts=false --no-audit --no-fund || goto fail_tui
call node_modules\.bin\bun --version >nul 2>&1 || goto no_bun
call node_modules\.bin\bun run build || goto fail_tui
popd

if defined H7_DIST (set "DIST=%H7_DIST%") else (set "DIST=dist")
if not exist "%DIST%" mkdir "%DIST%" || goto fail
if exist "%DIST%\h7-server.exe" del /f /q "%DIST%\h7-server.exe" || goto fail
if exist "%DIST%\h7.exe" del /f /q "%DIST%\h7.exe" || goto fail
copy /y "%TARGET%\%HOST%\release\h7-server.exe" "%DIST%\h7-server.exe" >nul || goto fail
copy /y "%TARGET%\%HOST%\release\fake-claude.exe" "%DIST%\fake-claude.exe" >nul || goto fail
if exist "%DIST%\scenarios" rmdir /s /q "%DIST%\scenarios"
xcopy /e /i /q /y devtools\fake-claude\scenarios "%DIST%\scenarios" >nul || goto fail
copy /y clients\tui\dist\h7.exe "%DIST%\h7.exe" >nul || goto fail
for %%T in (h7pkg h7up) do (
    if exist "%DIST%\%%T" rmdir /s /q "%DIST%\%%T"
    mkdir "%DIST%\%%T" || goto fail
    copy /y packaging\%%T\*.py "%DIST%\%%T\" >nul || goto fail
)
echo built %DIST%\h7.exe, %DIST%\h7-server.exe, %DIST%\h7pkg and %DIST%\h7up
popd
exit /b 0

:no_bun
echo error: npm ci did not install a working Bun ^(clients\tui\node_modules\.bin\bun^). 1>&2
echo Check your npm config for omit=dev or ignore-scripts=true, and NODE_ENV=production. 1>&2
:fail_tui
popd
:fail
popd
exit /b 1
