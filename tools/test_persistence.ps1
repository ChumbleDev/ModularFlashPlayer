# Runs samples/shared_object.swf twice per plugin and checks run 1 = red, run 2 = green
# (i.e. a Flash SharedObject survived a process restart through the brokered storage).
param([string[]]$Plugins = @())
$ErrorActionPreference = 'Continue'
$exe = Join-Path $PSScriptRoot '..\target\release\modular-flash-player.exe'
$swf = Join-Path $PSScriptRoot '..\samples\shared_object.swf'
$data = Join-Path $env:LOCALAPPDATA 'ModularFlashPlayer\FlashData'
$Plugins = @($Plugins | ForEach-Object { $_ -split ',' } | Where-Object { $_ })
if (-not $Plugins) { $Plugins = @('') }
$fail = 0
foreach ($p in $Plugins) {
  Remove-Item -Recurse -Force $data -ErrorAction SilentlyContinue
  $a = @('--probe'); if ($p) { $a += @('--plugin', $p) }
  $res = 1..2 | ForEach-Object { (cmd /c ('"{0}" {1} "{2}" 2>&1' -f $exe, ($a -join ' '), $swf) | Select-String 'centre BGRA = \[(\d+), (\d+), (\d+)' | Select-Object -Last 1).Matches.Groups[1..3].Value -join ',' }
  $ok = ($res[0] -eq '0,0,255') -and ($res[1] -eq '0,255,0')
  "{0}: run1={1} run2={2} => {3}" -f ($(if ($p) { $p } else { 'default plugin' })), $res[0], $res[1], $(if ($ok) { 'PASS' } else { 'FAIL' })
  if (-not $ok) { $fail++ }
}
exit $fail
