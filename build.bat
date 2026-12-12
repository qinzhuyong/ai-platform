@echo off
chcp 65001 >nul
setlocal EnableDelayedExpansion

set "SCRIPT_DIR=%~dp0"
cd /d "%SCRIPT_DIR%"

rem 读取 rust_build 根目录统一工具链配置 (toolchain.ini)
call "%~dp0..\toolchain-env.bat"
if errorlevel 1 exit /b 1

set "OUT_DIR=C:\AI\bin"
set "MAIN_EXE=%OUT_DIR%\ai-platform.exe"
set "ICON_PNG=%SCRIPT_DIR%assets\app-icon.png"
set "LLAMA_DIR=C:\AI\llama-cuda"
set "SOFTGL_SRC=%SCRIPT_DIR%..\runtime\softgl"

echo ================================================
echo  AI 推理服务平台 构建流程
echo  toolchain: %RUSTUP_HOME%
echo  输出目录: %OUT_DIR%
echo ================================================

echo [1/6] cargo build --release --offline ...
"%CARGO%" build --release --offline
if errorlevel 1 (
    echo [提示] 离线构建失败, 尝试联网构建 ...
    "%CARGO%" build --release
    if errorlevel 1 ( echo [失败] cargo build 出错 & exit /b 1 )
)
if not exist "target\release\ai-platform.exe" ( echo [失败] 未找到 target\release\ai-platform.exe & exit /b 1 )

echo [2/6] 部署主程序 -^> "%MAIN_EXE%"
if not exist "%OUT_DIR%" mkdir "%OUT_DIR%"
if errorlevel 1 ( echo [失败] 创建输出目录失败 & exit /b 1 )
copy /y "target\release\ai-platform.exe" "%MAIN_EXE%" >nul
if errorlevel 1 ( echo [失败] 复制主程序失败 & exit /b 1 )

echo [3/6] 同步参数配置 config.ini -^> "%OUT_DIR%"
if not exist "%OUT_DIR%\config.ini" (
    copy /y "%SCRIPT_DIR%config.ini" "%OUT_DIR%\config.ini" >nul
    echo        已生成默认 config.ini
) else (
    echo        [跳过] 已存在 config.ini, 保留现场参数
)

echo [4/6] 同步运行时依赖库 -^> "%OUT_DIR%"
if exist "%SOFTGL_SRC%\*.dll" (
    if not exist "%OUT_DIR%\softgl" mkdir "%OUT_DIR%\softgl"
    xcopy /y /q "%SOFTGL_SRC%\*.dll" "%OUT_DIR%\softgl\" >nul
    if errorlevel 1 ( echo [失败] 复制软件渲染 DLL 失败 & exit /b 1 )
    echo        软件渲染依赖: softgl\libgallium_wgl.dll, softgl\opengl32.dll
) else (
    echo        [跳过] 未找到 %SOFTGL_SRC%\*.dll, 仅使用 wgpu/OpenGL
)

echo [5/6] 检查 llama.cpp 运行时依赖 "%LLAMA_DIR%"
if exist "%LLAMA_DIR%\llama-server.exe" (
    echo        llama-server.exe 就绪, 同一套运行时可按 backend 参数切换 CUDA / 纯 CPU
) else (
    echo        [警告] 未找到 "%LLAMA_DIR%\llama-server.exe", 请检查 llama.cpp 部署
)

echo [6/6] 校验图标资源 "%MAIN_EXE%"
powershell -NoProfile -ExecutionPolicy Bypass -File "%SCRIPT_DIR%set-exe-icon.ps1" -ExePath "%MAIN_EXE%" -Verify
if errorlevel 1 (
    echo        [警告] 未检测到嵌入图标, 回退为构建后注入
    if not exist "%ICON_PNG%" ( echo [失败] 未找到图标源 %ICON_PNG% & exit /b 1 )
    powershell -NoProfile -ExecutionPolicy Bypass -File "%SCRIPT_DIR%set-exe-icon.ps1" -ExePath "%MAIN_EXE%" -PngPath "%ICON_PNG%"
    if errorlevel 1 ( echo [失败] 图标注入失败 & exit /b 1 )
    powershell -NoProfile -ExecutionPolicy Bypass -File "%SCRIPT_DIR%set-exe-icon.ps1" -ExePath "%MAIN_EXE%" -Verify
    if errorlevel 1 ( echo [失败] 图标注入后校验仍失败 & exit /b 1 )
) else (
    echo        图标已在编译期由 build.rs 嵌入, 校验通过
)

echo.
echo ================================================
echo  构建完成
echo    主程序  : %MAIN_EXE%
echo    配置    : %OUT_DIR%\config.ini
echo    依赖库  : %OUT_DIR%\softgl\
echo    日志目录: %OUT_DIR%\log\
echo ================================================
exit /b 0