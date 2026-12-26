@echo off
rem Put this file beside server.exe. Run "start.bat init" once to create the
rem operator account, then "start.bat" on election day.
cd /d "%~dp0"
set "EVOTE_DATA_DIR=%~dp0data"
if /i "%~1"=="init" (
    server.exe operator-init
    pause
    exit /b
)
set "EVOTE_ADDR=0.0.0.0:8080"
echo Operator page on this laptop: http://localhost:8080/operator
server.exe
pause
