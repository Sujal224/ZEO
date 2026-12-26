<#
.SYNOPSIS
  Creates a consistent local backup of ZEO's SQLite database, blob files,
  and Qdrant collection snapshot with SHA-256 checksums.
.PARAMETER BackupRoot
  Destination folder (for example an external drive or encrypted cloud-drive folder).
#>
param(
  [Parameter(Mandatory = $true)]
  [string]$BackupRoot,
  [string]$QdrantUrl = "http://127.0.0.1:6333",
  [string]$Collection = "zeo_text_768_v1"
)

$ErrorActionPreference = "Stop"
$RepoRoot = Resolve-Path (Join-Path $PSScriptRoot "..\..")
$Stamp = (Get-Date).ToUniversalTime().ToString("yyyyMMddTHHmmssZ")
$Dest = Join-Path $BackupRoot "zeo-backup-$Stamp"
$BlobsSrc = Join-Path $RepoRoot "data\blobs"
$DbSrc = Join-Path $RepoRoot "data\zeo.db"

New-Item -ItemType Directory -Path $Dest -Force | Out-Null

# 1. Copy SQLite database files (stop zeo-backend first for strict consistency).
if (Test-Path $DbSrc) {
  Copy-Item -Path $DbSrc -Destination (Join-Path $Dest "zeo.db") -Force
  foreach ($suffix in @("-wal", "-shm")) {
    $side = "$DbSrc$suffix"
    if (Test-Path $side) {
      Copy-Item -Path $side -Destination (Join-Path $Dest "zeo.db$suffix") -Force
    }
  }
} else {
  throw "SQLite database not found at $DbSrc"
}

# 2. Copy private uploaded blob files.
if (Test-Path $BlobsSrc) {
  Copy-Item -Path $BlobsSrc -Destination (Join-Path $Dest "blobs") -Recurse -Force
}

# 3. Capture Qdrant snapshot via local REST API (skip cleanly if Qdrant is stopped).
$QdrantSnapshot = $null
try {
  $resp = Invoke-RestMethod -Method Post -Uri "$QdrantUrl/collections/$Collection/snapshots" -TimeoutSec 30
  $QdrantSnapshot = $resp.result.name
  if ($QdrantSnapshot) {
    $SnapFile = Join-Path $Dest $QdrantSnapshot
    Invoke-WebRequest -UseBasicParsing -Uri "$QdrantUrl/collections/$Collection/snapshots/$QdrantSnapshot" -OutFile $SnapFile -TimeoutSec 60
  }
} catch {
  Write-Warning "Qdrant snapshot skipped (is Qdrant running at $QdrantUrl?): $($_.Exception.Message)"
}

# 4. Write SHA-256 manifest for integrity checks before any future restore.
$Files = Get-ChildItem -Path $Dest -Recurse -File | ForEach-Object {
  $Hash = (Get-FileHash -Path $_.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
  $Rel = $_.FullName.Substring($Dest.Length).TrimStart('\', '/')
  [ordered]@{ path = $Rel; bytes = $_.Length; sha256 = $Hash }
}

$Manifest = [ordered]@{
  created_at_utc = $Stamp
  collection = $Collection
  qdrant_snapshot = $QdrantSnapshot
  file_count = @($Files).Count
  files = $Files
}
$Manifest | ConvertTo-Json -Depth 5 | Set-Content -Path (Join-Path $Dest "manifest.json") -Encoding UTF8

Write-Host "Backup complete: $Dest"
