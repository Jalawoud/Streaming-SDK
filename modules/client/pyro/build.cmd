@echo off
setlocal
rem Use an x64 developer prompt or specify STREAMING_VCVARS64 and STREAMING_QMAKE.
rem The lab installation is a fallback when no tools are configured.
set "TOOLS=%USERPROFILE%\sources\.tools"
set "LAB_VCVARS=%TOOLS%\vs-buildtools\VC\Auxiliary\Build\vcvars64.bat"
if not defined STREAMING_VCVARS64 if /i not "%VSCMD_ARG_TGT_ARCH%"=="x64" if exist "%LAB_VCVARS%" set "STREAMING_VCVARS64=%LAB_VCVARS%"
if defined STREAMING_VCVARS64 (
    call "%STREAMING_VCVARS64%" || exit /b 1
)
where cl.exe >nul 2>&1 || goto :no_msvc
where nmake.exe >nul 2>&1 || goto :no_msvc
if defined VSCMD_ARG_TGT_ARCH if /i not "%VSCMD_ARG_TGT_ARCH%"=="x64" goto :no_msvc
if not defined STREAMING_QMAKE if defined QTDIR if exist "%QTDIR%\bin\qmake.exe" set "STREAMING_QMAKE=%QTDIR%\bin\qmake.exe"
if not defined STREAMING_QMAKE for %%Q in (qmake.exe) do set "STREAMING_QMAKE=%%~$PATH:Q"
if not defined STREAMING_QMAKE set "STREAMING_QMAKE=%TOOLS%\Qt\6.11.1\msvc2022_64\bin\qmake.exe"
if not exist "%STREAMING_QMAKE%" (
    echo Set STREAMING_QMAKE to the full path of Qt 6's MSVC qmake.exe. 1>&2
    exit /b 1
)

set "PROVIDER=%~dp0"
set "CODEC=%PROVIDER%..\..\..\runtime\vendor\pyro"
set "BUILD=%PROVIDER%..\..\target\pyro-msvc"
if not exist "%BUILD%" (
    mkdir "%BUILD%" || exit /b 1
)
pushd "%BUILD%" || exit /b 1
call :build
set "RESULT=%errorlevel%"
popd
exit /b %RESULT%

:no_msvc
echo Use an x64 MSVC developer prompt or set STREAMING_VCVARS64 to the path of vcvars64.bat. 1>&2
exit /b 1

:build
"%STREAMING_QMAKE%" -spec win32-msvc "%PROVIDER%windows-codec.pro" || exit /b 1
nmake /nologo || exit /b 1
rem The bundled codec supports native 10-bit planar buffers.
set "CXXFLAGS=/nologo /O2 /MD /EHsc /std:c++17"
set "LIBS=streaming_client_pyro_codec.lib user32.lib advapi32.lib shell32.lib ole32.lib dxgi.lib gdi32.lib"
set "PYRO=%CODEC%\pyrowave\pyrowave"
cl %CXXFLAGS% /LD /I"%PYRO%" /I"%PYRO%\Granite\third_party\khronos\vulkan-headers\include" /I"%CODEC%\app\streaming\video\pyrowave" ^
    "%PROVIDER%renderer.cpp" "%PROVIDER%calibration.cpp" /link /DEF:"%PROVIDER%renderer.def" ^
    /IMPLIB:"%PROVIDER%streaming-client-pyro.lib" /OUT:"%PROVIDER%streaming-client-pyro.dll" %LIBS% || exit /b 1
cl %CXXFLAGS% /I"%PYRO%" /I"%PYRO%\Granite\third_party\khronos\vulkan-headers\include" ^
    "%PROVIDER%fixture.cpp" /link /OUT:"%PROVIDER%pyro-fixture.exe" %LIBS% || exit /b 1
cl %CXXFLAGS% "%PROVIDER%renderer_test.cpp" /link /OUT:"%PROVIDER%renderer-test.exe" "%PROVIDER%streaming-client-pyro.lib" || exit /b 1
exit /b 0
