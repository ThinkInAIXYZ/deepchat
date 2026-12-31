@echo off
setlocal
pushd "%~dp0.."
cargo xtask %*
set "exit_code=%ERRORLEVEL%"
popd
exit /b %exit_code%
