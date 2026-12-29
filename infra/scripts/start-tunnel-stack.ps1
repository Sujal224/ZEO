<#
.SYNOPSIS
  Starts ZEO's local stack (Qdrant, backend, production frontend) and prints
  the matching Cloudflare Tunnel command without embedding any secrets.
.NOTES
  Before exposing ZEO over a Cloudflare Tunnel:
  - Set ZEO_ENV=production
  - Set ZEO_SESSION_COOKIE_SECURE=true
  - Set PUBLIC_ORIGIN=https://<your-tunnel-hostname>
  - Add <your-tunnel-hostname> to Firebase Console -> Authentication -> Settings -> Authorized domains
#>
param(
  [switch]$BuildFrontend
)

$ErrorActionPreference = "Stop"
$RepoRoot = Resolve-Path (Join-Path $PSScriptRoot "..\..")
$QdrantExe = Join-Path $RepoRoot "data\qdrant-bin\qdrant.exe"
$QdrantCfg = Join-Path $RepoRoot "data\qdrant-config.yaml"
$BackendExe = Join-Path $RepoRoot "target\debug\zeo-backend.exe"
$FrontendDir = Join-Path $RepoRoot "frontend"
$RootEnv = Join-Path $RepoRoot ".env"

if (-not (Test-Path $QdrantExe)) { throw "Missing Qdrant binary at $QdrantExe" }
if (-not (Test-Path $BackendExe)) { throw "Missing backend binary at $BackendExe (build with cargo build -p zeo-backend)" }
if (-not (Test-Path $RootEnv)) { throw "Missing root .env file" }

if (-not [string]::IsNullOrWhiteSpace($env:ZEO_DEV_INSECURE)) {
  throw "Refusing to start tunnel stack: ZEO_DEV_INSECURE is set in the environment."
}

$Cloudflared = Get-Command cloudflared -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Source
if (-not $Cloudflared -and (Test-Path "C:\Program Files (x86)\cloudflared\cloudflared.exe")) {
  $Cloudflared = "C:\Program Files (x86)\cloudflared\cloudflared.exe"
}
if (-not $Cloudflared) {
  Write-Warning "cloudflared is not installed. Install with: winget install --id Cloudflare.cloudflared"
}

Write-Host "1/4 Starting Qdrant on 127.0.0.1:6333..."
Start-Process -FilePath $QdrantExe -ArgumentList "--config-path", $QdrantCfg -WindowStyle Minimized

Write-Host "2/4 Loading .env and starting zeo-backend on 127.0.0.1:8080..."
Get-Content $RootEnv | ForEach-Object {
  $line = $_.Trim()
  if ($line -and -not $line.StartsWith("#")) {
    $idx = $line.IndexOf("=")
    if ($idx -gt 0) {
      $k = $line.Substring(0, $idx).Trim()
      $v = $line.Substring($idx + 1).Trim().Trim('"').Trim("'")
      if ($k -eq "ZEO_DEV_INSECURE" -and -not [string]::IsNullOrWhiteSpace($v)) {
        throw "Refusing to start tunnel stack: ZEO_DEV_INSECURE must not be set in .env."
      }
      [System.Environment]::SetEnvironmentVariable($k, $v, "Process")
    }
  }
}
Start-Process -FilePath $BackendExe -WorkingDirectory $RepoRoot -WindowStyle Minimized

Start-Sleep -Seconds 3
try {
  $health = Invoke-WebRequest -UseBasicParsing -Uri "http://127.0.0.1:8080/health" -TimeoutSec 5
  Write-Host "    Backend /health: $($health.StatusCode)"
  $ready = Invoke-WebRequest -UseBasicParsing -Uri "http://127.0.0.1:8080/ready" -TimeoutSec 5
  Write-Host "    Backend /ready: $($ready.StatusCode)"
} catch {
  Write-Warning "Backend did not report ready yet: $($_.Exception.Message)"
}

if ($BuildFrontend -or -not (Test-Path (Join-Path $FrontendDir ".next\BUILD_ID"))) {
  Write-Host "3/4 Building Next.js production frontend..."
  pnpm.cmd --dir $FrontendDir build
}

Write-Host "4/4 Starting Next.js production server on 127.0.0.1:3000..."
Start-Process -FilePath "pnpm.cmd" -ArgumentList "--dir", $FrontendDir, "start", "-H", "127.0.0.1", "-p", "3000" -WindowStyle Minimized

Write-Host ""
Write-Host "Next step (choose one):"
Write-Host "  Quick temporary test : `"$Cloudflared`" tunnel --url http://127.0.0.1:3000"
Write-Host "  Permanent named tunnel: `"$Cloudflared`" tunnel run"
