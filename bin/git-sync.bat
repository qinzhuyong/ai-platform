@echo off
setlocal EnableDelayedExpansion
cd /d "%~dp0.."

set "GITHUB_URL=https://github.com/qinzhuyong/ai-platform.git"
set "GITEE_URL=https://gitee.com/the-power-of-the-sword/ai-platform.git"

echo ============================================================
echo  ai-platform dual-remote sync
echo  pull: github only    push: github + gitee
echo ============================================================

git rev-parse --git-dir >nul 2>&1
if errorlevel 1 (
    echo [ERROR] not a git repository: %CD%
    exit /b 1
)

echo [1/6] ensure remotes
git remote get-url github >nul 2>&1
if errorlevel 1 (
    git remote add github "%GITHUB_URL%"
) else (
    git remote set-url github "%GITHUB_URL%"
)
git remote get-url gitee >nul 2>&1
if errorlevel 1 (
    git remote add gitee "%GITEE_URL%"
) else (
    git remote set-url gitee "%GITEE_URL%"
)

for /f "delims=" %%b in ('git rev-parse --abbrev-ref HEAD') do set "BRANCH=%%b"
if "!BRANCH!"=="" (
    echo [ERROR] cannot resolve current branch
    exit /b 1
)
echo branch: !BRANCH!

echo [2/6] pull from github only
git fetch github --prune
if errorlevel 1 goto :fail
git pull --rebase --autostash github "!BRANCH!"
if errorlevel 1 goto :fail

echo [3/6] stage and commit
git add -A
git diff --cached --quiet
if errorlevel 1 (
    set "MSG=%~1"
    if "!MSG!"=="" set "MSG=chore: sync %DATE% %TIME%"
    git commit -m "!MSG!"
    if errorlevel 1 goto :fail
) else (
    echo no local change to commit
)

echo [4/6] push github
git push github "!BRANCH!"
if errorlevel 1 goto :fail

echo [5/6] push gitee
git push gitee "!BRANCH!"
if errorlevel 1 goto :fail

echo [6/6] verify
git log --oneline -1
echo github HEAD:
git ls-remote --heads github "!BRANCH!"
echo gitee HEAD:
git ls-remote --heads gitee "!BRANCH!"
echo [OK] sync finished
exit /b 0

:fail
echo [ERROR] sync aborted, please check the output above
exit /b 1