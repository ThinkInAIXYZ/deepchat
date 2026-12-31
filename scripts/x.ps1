#!/usr/bin/env pwsh
$ErrorActionPreference = 'Stop'
$RepoRoot = Split-Path -Parent $PSScriptRoot
Push-Location $RepoRoot
try {
  & cargo xtask @args
  exit $LASTEXITCODE
} finally {
  Pop-Location
}
