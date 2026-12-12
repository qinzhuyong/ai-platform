@echo off
setlocal EnableDelayedExpansion
cd /d "%~dp0.."

set "GITHUB_URL=https://github.com/qinzhuyong/ai-platform.git"
set "GITEE_URL=https://gitee.com/the-power-of-the-sword/ai-platform.git"
set "RETRIES=5"
set "RETRY_WAIT=8"

echo ============================================================
echo  ai-platform dual-remote sync
echo  pull: github only    push: github + gitee
echo  network retry: %RETRIES% attempts, %RETRY_WAIT%s interval
echo ============================================================

for /f "delims=" %%g in ('git rev-parse --absolute-git-dir 2^>nul') do set "GITDIR=%%g"
if "!GITDIR!"=="" (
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
call :retry_fetch github
if errorlevel 1 goto :fail
call :retry_pull
if errorlevel 1 goto :fail

echo [3/6] stage and commit local changes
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
call :retry_push github
if errorlevel 1 goto :fail

echo [5/6] push gitee
call :retry_push gitee
if errorlevel 1 goto :fail

echo [6/6] verify
git log --oneline -1
echo refresh tracking refs
call :retry_fetch gitee
call :retry_fetch origin
echo github HEAD:
call :retry_ls github
echo gitee HEAD:
call :retry_ls gitee
echo [OK] sync finished
exit /b 0

:retry_fetch
set "RM=%~1"
set /a N=0
:fetch_try
set /a N+=1
git fetch !RM! --prune
if not errorlevel 1 exit /b 0
if !N! GEQ %RETRIES% (
    echo [ERROR] git fetch !RM! failed after !N! attempts, check your network
    exit /b 1
)
echo [WARN] git fetch !RM! failed ^(attempt !N!/%RETRIES%^), retry in %RETRY_WAIT%s ...
call :sleep %RETRY_WAIT%
goto :fetch_try

:retry_pull
set /a N=0
:pull_try
set /a N+=1
git pull --rebase --autostash github "!BRANCH!"
if not errorlevel 1 exit /b 0
if exist "!GITDIR!\rebase-merge" goto :pull_conflict
if exist "!GITDIR!\rebase-apply" goto :pull_conflict
if !N! GEQ %RETRIES% (
    echo [ERROR] git pull failed after !N! attempts, check your network
    exit /b 1
)
echo [WARN] git pull failed ^(attempt !N!/%RETRIES%^), retry in %RETRY_WAIT%s ...
call :sleep %RETRY_WAIT%
goto :pull_try

:pull_conflict
echo [HINT] rebase conflict detected, resolve it then run: git rebase --continue
exit /b 1

:retry_push
set "RM=%~1"
set /a N=0
:push_try
set /a N+=1
git push "!RM!" "!BRANCH!"
if not errorlevel 1 exit /b 0
if !N! GEQ %RETRIES% (
    echo [ERROR] git push !RM! failed after !N! attempts, check your network
    exit /b 1
)
echo [WARN] git push !RM! failed ^(attempt !N!/%RETRIES%^), retry in %RETRY_WAIT%s ...
call :sleep %RETRY_WAIT%
goto :push_try

:retry_ls
set "RM=%~1"
set /a N=0
:ls_try
set /a N+=1
git ls-remote --heads "!RM!" "!BRANCH!"
if not errorlevel 1 exit /b 0
if !N! GEQ %RETRIES% (
    echo [WARN] git ls-remote !RM! failed, skip verify
    exit /b 0
)
call :sleep %RETRY_WAIT%
goto :ls_try

:sleep
set /a SL=%~1+1
ping -n !SL! -w 1000 127.0.0.1 >nul 2>&1
exit /b 0

:fail
echo [ERROR] sync aborted, please check the output above
exit /b 1