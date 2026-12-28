@echo off
setlocal
cd /d "%~dp0"
set "work=%TEMP%\streaming-renderer-%RANDOM%-%RANDOM%"
mkdir "%work%" || exit /b 1
for %%D in (0 1) do for %%C in (0 1) do (
    pyro-fixture.exe %%D %%C "%work%\frames.bin" || goto :failed
    renderer-test.exe %%D %%C "%work%\frames.bin" || goto :failed
)
rmdir /s /q "%work%"
exit /b 0
:failed
echo Failing fixture in "%work%"
exit /b 1
