@echo off
setlocal
cd /d "%~dp0.."
where py >nul 2>nul
if errorlevel 1 goto python
py -3 showcase\server.py --open --port 0 %*
goto done
:python
python showcase\server.py --open --port 0 %*
:done
set "showcase_rc=%errorlevel%"
if not "%showcase_rc%"=="0" pause
exit /b %showcase_rc%
