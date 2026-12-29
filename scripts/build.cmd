@echo off
rem Moved to devtools\scripts\build.cmd in 0.6.1. This forwarder stays for
rem one release, for `h7 update` from 0.6.0 and older, which runs
rem scripts\build.cmd in a source clone; it goes in 0.6.2.
call "%~dp0..\devtools\scripts\build.cmd" %*
exit /b %ERRORLEVEL%
