@echo off
rem Packs your vimp logs (with IPs, join codes, passwords and your name taken out) into one ZIP on the Desktop
rem and shows it in Explorer. Nothing is uploaded: send the ZIP yourself.
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0tools\send-logs.ps1" -Open
if errorlevel 1 pause
