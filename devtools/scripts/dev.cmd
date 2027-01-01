@echo off
rem Runs this checkout's H7 in a dev home (%USERPROFILE%\.h7-dev), reloading
rem it as you edit: devtools\dev\dev.py. The cmd.exe twin of devtools/scripts/dev.
rem
rem   devtools\scripts\dev.cmd [stop ^| status ^| logs [-f]] [--name N] [--no-tui] [--no-watch]

setlocal
set "DEV=%~dp0..\..\devtools\dev\dev.py"
where py >nul 2>&1 || goto python
py -3 -B "%DEV%" %*
exit /b %ERRORLEVEL%
:python
python -B "%DEV%" %*
exit /b %ERRORLEVEL%
