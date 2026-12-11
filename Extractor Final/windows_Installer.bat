@echo off
setlocal EnableExtensions EnableDelayedExpansion
set "PYTHONIOENCODING=utf-8"
set "PYTHONUTF8=1"

echo ====================================================
echo PRISM EXTRACTOR INSTALLER - WINDOWS
echo ====================================================

echo.
echo ====================================================
echo Checking for a supported Python (3.12-3.14)...
echo ====================================================

set "PYCMD="

:: Prefer the Python launcher because it selects the requested minor version
:: even when another Python version appears first on PATH. 3.12 is Prism's
:: baseline; 3.13 and 3.14 are also supported.
where py >nul 2>nul
if not errorlevel 1 (
    for %%V in (12 13 14) do (
        if not defined PYCMD (
            for /f "delims=" %%P in ('py -3.%%V -c "import sys; print(sys.executable)" 2^>nul') do set "PYCMD=%%P"
        )
    )
)

:: The Python install manager uses versioned runtime directories that are not
:: always registered with `py` or placed on PATH. Check them directly.
if not defined PYCMD (
    for %%V in (12 13 14) do (
        if not defined PYCMD (
            if exist "%LOCALAPPDATA%\Python\pythoncore-3.%%V-64\python.exe" set "PYCMD=%LOCALAPPDATA%\Python\pythoncore-3.%%V-64\python.exe"
            if not defined PYCMD if exist "%LOCALAPPDATA%\Python\pythoncore-3.%%V-32\python.exe" set "PYCMD=%LOCALAPPDATA%\Python\pythoncore-3.%%V-32\python.exe"
            if not defined PYCMD if exist "%LOCALAPPDATA%\Programs\Python\Python3%%V\python.exe" set "PYCMD=%LOCALAPPDATA%\Programs\Python\Python3%%V\python.exe"
            if not defined PYCMD if exist "%ProgramFiles%\Python3%%V\python.exe" set "PYCMD=%ProgramFiles%\Python3%%V\python.exe"
        )
    )
)

:: Otherwise accept a PATH python only when its version is supported.
if not defined PYCMD (
    where python >nul 2>nul
    if not errorlevel 1 (
        for /f "tokens=2" %%v in ('python --version 2^>^&1') do set "PY_VER=%%v"
        echo Detected Python version: !PY_VER!
        echo !PY_VER! | findstr /R "^3\.1[0-4]\." >nul
        if not errorlevel 1 set "PYCMD=python"
    )
)

if not defined PYCMD (
    echo No supported Python was found. Installing Python 3.12 through WinGet...
    where winget >nul 2>nul
    if errorlevel 1 (
        echo ERROR: WinGet is not available on this Windows installation.
        echo Install App Installer from the Microsoft Store, then run this installer again.
        exit /b 1
    )

    winget install --id Python.Python.3.12 -e --source winget --accept-source-agreements --accept-package-agreements
    if errorlevel 1 (
        echo ERROR: WinGet could not install Python 3.12.
        exit /b 1
    )

    :: Refresh this process PATH. WinGet may install through the Python install
    :: manager, the classic per-user directory, or a machine-wide install.
    set "PATH=%LOCALAPPDATA%\Python\pythoncore-3.12-64;%LOCALAPPDATA%\Python\pythoncore-3.12-32;%LOCALAPPDATA%\Programs\Python\Python312;%LOCALAPPDATA%\Programs\Python\Python312\Scripts;%ProgramFiles%\Python312;%ProgramFiles%\Python312\Scripts;%LOCALAPPDATA%\Microsoft\WindowsApps;%PATH%"

    if exist "%LOCALAPPDATA%\Python\pythoncore-3.12-64\python.exe" set "PYCMD=%LOCALAPPDATA%\Python\pythoncore-3.12-64\python.exe"
    if not defined PYCMD if exist "%LOCALAPPDATA%\Python\pythoncore-3.12-32\python.exe" set "PYCMD=%LOCALAPPDATA%\Python\pythoncore-3.12-32\python.exe"
    if not defined PYCMD if exist "%LOCALAPPDATA%\Programs\Python\Python312\python.exe" set "PYCMD=%LOCALAPPDATA%\Programs\Python\Python312\python.exe"
    if not defined PYCMD if exist "%ProgramFiles%\Python312\python.exe" set "PYCMD=%ProgramFiles%\Python312\python.exe"

    if not defined PYCMD (
        where py >nul 2>nul
        if not errorlevel 1 (
            for /f "delims=" %%P in ('py -3.12 -c "import sys; print(sys.executable)" 2^>nul') do set "PYCMD=%%P"
        )
    )

    if not defined PYCMD (
        where python >nul 2>nul
        if not errorlevel 1 (
            for /f "tokens=2" %%v in ('python --version 2^>^&1') do set "PY_VER=%%v"
            echo !PY_VER! | findstr /R "^3\.12\." >nul
            if not errorlevel 1 set "PYCMD=python"
        )
    )
)

if not defined PYCMD (
    echo ERROR: Python 3.12 was installed but could not be found in this session.
    echo Close and reopen the installer or Command Prompt, then try again.
    exit /b 1
)

for /f "tokens=2" %%v in ('"%PYCMD%" --version 2^>^&1') do set "PY_VER=%%v"
echo Using Python !PY_VER! via %PYCMD%
echo.
echo ====================================================
echo Installing System Dependencies (FFmpeg Essentials)...
echo ====================================================

winget install --id Gyan.FFmpeg.Shared -e --source winget --accept-source-agreements --accept-package-agreements

:: Refresh environment PATH and locate FFmpeg from the WinGet package if needed.
for /f "tokens=2*" %%A in ('reg query "HKLM\SYSTEM\CurrentControlSet\Control\Session Manager\Environment" /v PATH 2^>nul') do set "SYS_PATH=%%B"
for /f "tokens=2*" %%A in ('reg query "HKCU\Environment" /v PATH 2^>nul') do set "USER_PATH=%%B"
set "PATH=%SYS_PATH%;%USER_PATH%;%LOCALAPPDATA%\Microsoft\WinGet\Links;%LOCALAPPDATA%\Python\pythoncore-3.12-64;%LOCALAPPDATA%\Programs\Python\Python312;%LOCALAPPDATA%\Programs\Python\Python312\Scripts;%PATH%"

for /d %%D in ("%LOCALAPPDATA%\Microsoft\WinGet\Packages\Gyan.FFmpeg*") do (
    for /r "%%D" %%F in (ffmpeg.exe) do set "PATH=%%~dpF;!PATH!"
)

where ffmpeg >nul 2>nul
if not errorlevel 1 (
    echo [SUCCESS] FFmpeg bound successfully to the current installer session.
) else (
    echo [NOTICE] FFmpeg was installed but is not currently on PATH. Restart Windows if required.
)

echo.
echo ====================================================
echo Python packages
echo ====================================================
echo Prism keeps its Python packages in an isolated environment at
echo   %USERPROFILE%\.prism\env
echo Preparing that environment now. This is a one-time download and can
echo take several minutes on a slow connection.
echo ====================================================
"%PYCMD%" "%~dp0master_extractor.py" --bootstrap-only
if errorlevel 1 (
    echo ERROR: The isolated extractor environment could not be prepared.
    echo Check your network connection and run the installer again.
    exit /b 1
)
echo.
echo [SUCCESS] Extractor environment ready.

echo.
echo ====================================================
echo Windows setup complete. The extractor will use a supported Python automatically.
echo ====================================================
