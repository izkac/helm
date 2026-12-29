# Read-only benchmark of S:\archive with master vs branch quickthorn-cli. Run elevated (cache purge needs admin).
$ErrorActionPreference = 'Stop'
$d = $PSScriptRoot
$out = Join-Path $d 'results-cli.txt'
$dir = 'S:\archive'
$bins = [ordered]@{
  master = 'S:\Projects\quickthorn\target\release\quickthorn-cli.exe'
  branch = 'S:\Projects\quickthorn\.claude\worktrees\windows-bulk-enum\target\release\quickthorn-cli.exe'
}
"start $(Get-Date -Format o)" | Set-Content $out
try {
  Add-Type -Path (Join-Path $d 'ColdBench.cs')
  function Time([string]$cli) { $s = [Diagnostics.Stopwatch]::StartNew(); & $cli ls $dir --len 10 | Out-Null; $s.ElapsedMilliseconds }
  foreach ($round in 1..3) {
    foreach ($k in $bins.Keys) {
      $purge = [ColdBench]::PurgeStandby()
      Start-Sleep -Seconds 3
      & $bins[$k] --help | Out-Null   # page the exe back in so its own load is not counted
      "cold $k round$round | $purge | ms=$(Time $bins[$k])" | Add-Content $out
    }
  }
  foreach ($k in $bins.Keys) { Time $bins[$k] | Out-Null }   # prime
  foreach ($round in 1..5) {
    foreach ($k in $bins.Keys) { "warm $k round$round | ms=$(Time $bins[$k])" | Add-Content $out }
  }
} catch {
  "ERROR $_" | Add-Content $out
}
"end $(Get-Date -Format o)" | Add-Content $out
