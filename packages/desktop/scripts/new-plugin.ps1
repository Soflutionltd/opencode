<#
.SYNOPSIS
  5-second scaffolder for OpenCode (Rune) PsychoScript plugins (.ts, .tsx, or .js).

.EXAMPLE
  pwsh scripts/new-plugin.ps1 hello-demo
  pwsh scripts/new-plugin.ps1 hello-demo --tsx --dir .\my-plugins
  pwsh scripts/new-plugin.ps1 hello-demo --ts --dir .\my-plugins
#>
$ErrorActionPreference = 'Stop'
$from = (Get-Location).ProviderPath
Push-Location (Split-Path $PSScriptRoot -Parent)
try {
  & cargo run -q -p opencode-dev-tools -- new-plugin --from $from @Args
  exit $LASTEXITCODE
} finally {
  Pop-Location
}
