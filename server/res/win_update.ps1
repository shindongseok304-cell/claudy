# Claudy Windows 갱신기. claudy_update 도구가 Claudy\_upd 에 새 파일을 둔 뒤 이 스크립트를 따로 띄운다.
# 순서: 서버 교체(실행 중이어도 이름 바꾸기로 교체) → 설정 앱 교체 → 터널 확인 → 실패하면 이전 설정 앱으로 되돌리고, 그래도 안 되면 비상 터널.
# 결과는 Claudy\update.log 마지막 줄 RESULT ... 로 남긴다.
param([switch]$Show)
$ErrorActionPreference = 'Continue'
$d = Join-Path $env:USERPROFILE 'Claudy'
$u = Join-Path $d '_upd'
$log = Join-Path $d 'update.log'
$stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
$old = Join-Path $d "_old\$stamp"
function L($m) { Add-Content -Path $log -Value ("{0:yyyy-MM-dd HH:mm:ss} {1}" -f (Get-Date), $m) -Encoding UTF8 }
function StartMgr($exe) {
  # 로그온한 사용자 화면에서 실행한다(작업 스케줄러 COM, 경로에 공백이 있어도 된다)
  $svc = New-Object -ComObject Schedule.Service; $svc.Connect(); $f = $svc.GetFolder('\')
  $td = $svc.NewTask(0); $td.Principal.LogonType = 3
  $td.Settings.ExecutionTimeLimit = 'PT0S'; $td.Settings.DisallowStartIfOnBatteries = $false; $td.Settings.StopIfGoingOnBatteries = $false
  $a = $td.Actions.Create(0); $a.Path = $exe; if (-not $Show) { $a.Arguments = '--background' }
  $f.RegisterTaskDefinition('ClaudyManagerStart', $td, 6, $null, $null, 3) | Out-Null
  $f.GetTask('\ClaudyManagerStart').Run($null) | Out-Null
  Start-Sleep 3
  $f.DeleteTask('ClaudyManagerStart', 0)
}
function TunnelOk($since) {
  $tl = Join-Path $env:USERPROFILE '.claudy\tunnel.log'
  for ($i = 0; $i -lt 12; $i++) {
    Start-Sleep 5
    $line = Get-Content $tl -Encoding UTF8 -Tail 1 -ErrorAction SilentlyContinue
    if ($line -match '^(\S+ \S+) ssh .*pid (\d+)$') {
      $when = [datetime]::ParseExact($Matches[1], 'yyyy-MM-dd HH:mm:ss', $null)
      if ($when -ge $since.AddSeconds(-2) -and ((Get-Date) - $when).TotalSeconds -ge 10 -and (Get-Process -Id ([int]$Matches[2]) -ErrorAction SilentlyContinue)) { return $true }
    }
  }
  return $false
}
function MgrOk() {
  # 켜진 뒤 5초를 버티는지 본다
  for ($i = 0; $i -lt 20; $i++) {
    Start-Sleep 1
    if (Get-Process ClaudyManager -ErrorAction SilentlyContinue) { Start-Sleep 5; return [bool](Get-Process ClaudyManager -ErrorAction SilentlyContinue) }
  }
  return $false
}
function Ext() {
  # Claude 앱이 확장 폴더에 설치한 Claudy. 앱을 받은 곳에 따라 두 자리 가운데 하나에 있다
  Get-ChildItem -Path (Join-Path $env:APPDATA 'Claude\Claude Extensions\*'), (Join-Path $env:LOCALAPPDATA 'Packages\Claude_*\LocalCache\Roaming\Claude\Claude Extensions\*') -Directory -ErrorAction SilentlyContinue | Where-Object {
    (Test-Path (Join-Path $_.FullName 'server\claudy.exe')) -and ((Get-Content (Join-Path $_.FullName 'manifest.json') -Raw -Encoding UTF8 -ErrorAction SilentlyContinue) -match '"name"\s*:\s*"claudy"')
  } | ForEach-Object { $_.FullName }
}
function TunnelOn() {
  $m = Join-Path $env:USERPROFILE '.claudy\manager.toml'
  return (Test-Path $m) -and ((Get-Content $m -Raw -Encoding UTF8) -match '(?m)^tunnel_enabled\s*=\s*true')
}
L "갱신 시작"
# 이 갱신기를 띄운 접속이 결과를 받고 닫힐 시간을 준다(설정 앱을 끄면 터널이 잠시 끊긴다)
Start-Sleep 8
New-Item -ItemType Directory -Force $old | Out-Null
$result = 'ok'; $n = 0; $exts = @()
$srv = Join-Path $u 'claudy.exe'
if (Test-Path $srv) {
  # 켜지지 않는 서버로는 아무것도 바꾸지 않는다
  $v = & $srv --version 2>$null
  if (-not $v) { L "새 서버가 실행되지 않음(종료 코드 $LASTEXITCODE) $($Error[0])"; Remove-Item -Recurse -Force $u -ErrorAction SilentlyContinue; L "RESULT fail"; exit 1 }
  New-Item -ItemType Directory -Force (Join-Path $d 'server') | Out-Null
  $exts = @(Ext)
  foreach ($e in $exts) {
    $n++; $k = Join-Path $old "ext$n"; New-Item -ItemType Directory -Force $k | Out-Null
    Move-Item -Force (Join-Path $e 'server\claudy.exe') (Join-Path $k 'claudy.exe'); Copy-Item -Force $srv (Join-Path $e 'server\claudy.exe')
    $m = Join-Path $u 'manifest.json'
    if (Test-Path $m) { Copy-Item -Force (Join-Path $e 'manifest.json') (Join-Path $k 'manifest.json'); Copy-Item -Force $m (Join-Path $e 'manifest.json') }
    L "확장 폴더의 서버 교체"
  }
  $cur = Join-Path $d 'server\claudy.exe'
  if (Test-Path $cur) { Move-Item -Force $cur (Join-Path $old 'claudy.exe') }
  Copy-Item -Force $srv $cur
  L "서버 교체(Claude 앱을 다시 켜면 적용)"
}
$man = Join-Path $u 'manifest.json'
if (Test-Path $man) {
  $curm = Join-Path $d 'manifest.json'
  if (Test-Path $curm) { Copy-Item -Force $curm (Join-Path $old 'manifest.json') }
  Copy-Item -Force $man $curm
  L "manifest 교체"
}
$mgr = Join-Path $u 'ClaudyManager.exe'
if (Test-Path $mgr) {
  $curg = Join-Path $d 'ClaudyManager.exe'
  Get-Process ClaudyManager -ErrorAction SilentlyContinue | Stop-Process -Force
  Start-Sleep 2
  if (Test-Path $curg) { Copy-Item -Force $curg (Join-Path $old 'ClaudyManager.exe') }
  # 백신이 끈 프로그램의 파일을 잠시 붙잡고 있으면 복사가 안 된다. 바뀐 것을 확인할 때까지 다시 한다
  $want = (Get-FileHash $mgr).Hash
  for ($i = 0; $i -lt 30; $i++) {
    Copy-Item -Force $mgr $curg -ErrorAction SilentlyContinue
    if ((Get-FileHash $curg -ErrorAction SilentlyContinue).Hash -eq $want) { break }
    Start-Sleep 1
  }
  if ($i -ge 30) { L "설정 앱 파일이 잠겨 있어 바꾸지 못함. 이전 것을 다시 켬"; $result = 'locked' }
  $t0 = Get-Date
  StartMgr $curg
  L "설정 앱 교체 후 실행"
  if (-not (MgrOk)) {
    L "새 설정 앱이 켜지지 않아 이전 것으로 되돌림"
    $result = 'rollback'
    Get-Process ClaudyManager -ErrorAction SilentlyContinue | Stop-Process -Force
    $prev = Join-Path $old 'ClaudyManager.exe'
    if (Test-Path $prev) { Copy-Item -Force $prev $curg }
    # 서버도 함께 되돌린다
    for ($i = 1; $i -le $n; $i++) {
      $k = Join-Path $old "ext$i"; $e = @($exts)[$i - 1]
      foreach ($p in @(@('claudy.exe', 'server\claudy.exe'), @('manifest.json', 'manifest.json'))) {
        $s = Join-Path $k $p[0]; $t = Join-Path $e $p[1]
        if (Test-Path $s) { if (Test-Path $t) { Move-Item -Force $t "$s.new" }; Copy-Item -Force $s $t }
      }
    }
    foreach ($p in @(@('claudy.exe', 'server\claudy.exe'), @('manifest.json', 'manifest.json'))) {
      $s = Join-Path $old $p[0]; $t = Join-Path $d $p[1]
      if (Test-Path $s) { if (Test-Path $t) { Move-Item -Force $t "$s.new" }; Copy-Item -Force $s $t }
    }
    if (Test-Path $prev) { $t0 = Get-Date; StartMgr $curg }
  }
  if (TunnelOn) {
    if (TunnelOk $t0) { L "터널 확인됨" } else {
      L "터널 확인 실패. 이전 설정 앱으로 되돌림"
      $result = 'rollback'
      Get-Process ClaudyManager -ErrorAction SilentlyContinue | Stop-Process -Force
      Start-Sleep 2
      $prev = Join-Path $old 'ClaudyManager.exe'
      if (Test-Path $prev) { Copy-Item -Force $prev $curg }
      $t1 = Get-Date
      StartMgr $curg
      if (TunnelOk $t1) { L "이전 설정 앱으로 터널 복구" } else {
        $tp = Join-Path $d 'tunnel\tunnel.ps1'
        if (Test-Path $tp) { Start-Process powershell.exe -ArgumentList "-NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File `"$tp`"" -WindowStyle Hidden; L "비상 터널 실행" }
        $result = 'fail'
      }
    }
  }
}
Remove-Item -Recurse -Force $u -ErrorAction SilentlyContinue
L "RESULT $result"
# 백신이 실행을 붙잡으면 되돌린 것도 켜지지 않아 그 PC 에 다시 접속할 길이 없어진다.
# 한 번 켜질 때까지 처음 30분은 1분마다, 그 뒤로는 하루 동안 10분마다 다시 켠다. 켜지면 끝내므로 사용자가 나중에 끈 것은 다시 켜지 않는다
$curg = Join-Path $d 'ClaudyManager.exe'
$t0 = Get-Date; $tries = 0
while ((Test-Path $curg) -and -not (Get-Process ClaudyManager -ErrorAction SilentlyContinue)) {
  $min = ((Get-Date) - $t0).TotalMinutes
  if ($min -ge 1440) { L "하루 동안 설정 앱을 켜지 못해 멈춤. ClaudyManager.exe 를 직접 실행해야 함"; break }
  StartMgr $curg
  $tries++
  Start-Sleep $(if ($min -lt 30) { 57 } else { 597 })
}
if ($tries -and (Get-Process ClaudyManager -ErrorAction SilentlyContinue)) { L "설정 앱이 다시 켜짐(다시 실행 $tries 번)" }
