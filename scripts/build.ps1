$ErrorActionPreference = 'Stop'

$RepoRoot = Split-Path -Parent $PSScriptRoot
$Manifest = Join-Path $RepoRoot 'src-tauri\Cargo.toml'
$BuiltExe = Join-Path $RepoRoot 'src-tauri\target\release\FocusNoise.exe'
$DestExe = Join-Path $RepoRoot 'FocusNoise.exe'

Write-Host '[FocusNoise] Building release binary...'
cargo build --release --manifest-path $Manifest
if ($LASTEXITCODE -ne 0) {
    throw "cargo build failed with exit code $LASTEXITCODE"
}

if (-not (Test-Path $BuiltExe)) {
    throw "Built binary not found: $BuiltExe"
}

# Abort if the destination executable is currently running to avoid file-lock errors.
$DestFull = [System.IO.Path]::GetFullPath($DestExe)
$Running = Get-Process -Name 'FocusNoise' -ErrorAction SilentlyContinue | Where-Object {
    try {
        $_.Path -and ([System.IO.Path]::GetFullPath($_.Path) -ieq $DestFull)
    } catch {
        $false
    }
}
if ($Running) {
    $Pids = ($Running | ForEach-Object { $_.Id }) -join ', '
    throw "FocusNoise.exe is currently running (PID: $Pids). Close it before deploying."
}

Copy-Item -LiteralPath $BuiltExe -Destination $DestExe -Force
$SizeMB = [Math]::Round((Get-Item $DestExe).Length / 1MB, 2)
Write-Host "[FocusNoise] Deployed $DestExe ($SizeMB MB)"
