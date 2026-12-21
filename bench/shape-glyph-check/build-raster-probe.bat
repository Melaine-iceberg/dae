@echo off
rem Builds the standalone probes against the installed Qt without touching the
rem app's Cargo/cxx-qt build.
setlocal
set ROOT=%~dp0
if not defined QT set "QT=K:\Qt\6.12.1\msvc2022_64"
if not defined VCVARS set "VCVARS=C:\Program Files\Microsoft Visual Studio\18\Insiders\VC\Auxiliary\Build\vcvars64.bat"
call "%VCVARS%" >nul
set BUILD=%ROOT%out\build
if not exist "%BUILD%" mkdir "%BUILD%"
"%QT%\bin\rcc.exe" -name material_marks "%ROOT%material-marks.qrc" -o "%BUILD%\qrc_material_marks.cpp"
if errorlevel 1 exit /b 1
cl /nologo /std:c++17 /Zc:__cplusplus /permissive- /EHsc /MD /O2 /utf-8 ^
  /I"%ROOT%..\..\crates\dae-qt\cpp" ^
  /I"%QT%\include" /I"%QT%\include\QtCore" /I"%QT%\include\QtGui" ^
  "%ROOT%raster_probe.cpp" "%ROOT%..\..\crates\dae-qt\cpp\material_marks.cpp" ^
  "%BUILD%\qrc_material_marks.cpp" ^
  /Fo"%BUILD%\\" /Fe"%ROOT%out\raster_probe.exe" ^
  /link /LIBPATH:"%QT%\lib" Qt6Core.lib Qt6Gui.lib
if errorlevel 1 exit /b 1
endlocal
