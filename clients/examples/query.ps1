# Direct HTTP use of GP-V from PowerShell (SDK13). Run by the HTTP
# acceptance (tests/http/run.sh) with PowerShell 7 for Linux.
#   $env:GPV_URL = "https://..."; $env:GPV_TOKEN = "..."; ./query.ps1 'count games'
param([Parameter(Mandatory)] [string] $Query)
$headers = @{ Authorization = "Bearer $env:GPV_TOKEN" }
$body = @{ query = $Query } | ConvertTo-Json -Compress
# Identifiers and counters are decimal strings: convert with [UInt64]::Parse.
Invoke-RestMethod -Method Post -Uri "$env:GPV_URL/v1/query" -Headers $headers `
  -ContentType "application/json" -Body $body -TimeoutSec 150 | ConvertTo-Json -Depth 20
