<#
.SYNOPSIS
  Runs all cheap repository guardrails before pushing.

.DESCRIPTION
  The same checks as scripts/guardrails.sh, in tools/dev/src/checks. They need nothing but Rust.

  Slow compile/lint checks remain separate:
    - scripts/clippy.sh
    - cargo check -p session-view --examples
    - pwsh scripts/web.ps1 -Check

.EXAMPLE
  pwsh scripts/guardrails.ps1
  pwsh scripts/guardrails.ps1 cursor-allow --list
#>
$ErrorActionPreference = 'Stop'
Push-Location (Split-Path $PSScriptRoot -Parent)
try {
  & cargo run -q -p opencode-dev-tools -- check @Args
  exit $LASTEXITCODE
} finally {
  Pop-Location
}
