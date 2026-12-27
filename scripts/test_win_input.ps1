# Windows 화면 내주기의 조작을 실제로 시험한다. 뷰어 → grc-host → 시험용 창.
# 진짜 마우스와 키보드를 움직이므로 쓰고 버리는 실행기에서만 돌린다
$ErrorActionPreference = 'Stop'
# 뷰어가 오류 출력에 적어도 끝까지 가서 하나씩 판정한다
if ($env:GITHUB_ACTIONS -ne 'true') { throw '쓰고 버리는 실행기에서만 돌립니다' }
[Console]::OutputEncoding = [Text.Encoding]::UTF8
$root = Split-Path $PSScriptRoot; $r = "$root\grc\target\release"
$d = "$env:RUNNER_TEMP\win-input"; $got = "$d\got"; mkdir $d, $got, "$d\home" -Force | Out-Null
$form = Start-Process powershell -PassThru -WindowStyle Hidden -ArgumentList '-NoProfile', '-STA', '-ExecutionPolicy', 'Bypass', '-File', "$PSScriptRoot\win_input\receiver.ps1", '-Out', $d
for ($i = 0; $i -lt 100 -and -not (Test-Path "$d\ready"); $i++) { Start-Sleep -Milliseconds 200 }
[IO.File]::WriteAllText("$d\pw", 'test password 0123')
[IO.File]::WriteAllText("$d\보낼 파일.txt", '한글 파일')
$typed = 'Claudy 한글 가나 ok'; $clip = '클립보드 한글'
$h = Start-Process "$r\grc-host.exe" -PassThru -NoNewWindow -ArgumentList '--bind', '127.0.0.1', '--port', '47862', '--policy', 'default', '--clipboard', 'both', '--allow-clipboard', '--files', '--data-dir', "$d\h", '--status-file', "$d\host.json", '--unattended-file', "$d\pw"
try {
  for ($i = 0; $i -lt 100 -and -not (Test-Path "$d\host.json"); $i++) { Start-Sleep -Milliseconds 200 }
  $s = Get-Content -Raw -Encoding UTF8 "$d\host.json" | ConvertFrom-Json
  $view = '--id', $s.id, '--addr', '127.0.0.1:47862', '--pin', $s.fingerprint, '--mode', 'unattended', '--password-file', "$d\pw", '--data-dir', "$d\v"
  $ErrorActionPreference = 'Continue'
  & "$r\grc-viewer.exe" @view --wait 3 --click '300,200' --type $typed --send-text $clip --send-file "$d\보낼 파일.txt" | Tee-Object "$d\viewer.txt"
  Start-Sleep 1
  $bad = 0
  function ok($name, $c, $v) { if ($c) { "통과 $name" } else { "실패 $name [$v]"; $script:bad++ } }
  $t = if (Test-Path "$d\text.txt") { [IO.File]::ReadAllText("$d\text.txt") } else { '' }
  ok '뷰어가 친 한글' ($t -eq $typed) $t
  $c = Get-Clipboard -Raw
  ok '한글 클립보드' ("$c".TrimEnd() -eq $clip) $c
  $f = "$env:USERPROFILE\Downloads\GRC 받은 파일\보낼 파일.txt"
  ok '한글 이름 파일 보내기' ((Test-Path $f) -and [IO.File]::ReadAllText($f) -eq '한글 파일') $f
  if ($bad) { throw "$bad 개 실패" }
} finally { Stop-Process -Id $h.Id, $form.Id -Force -ErrorAction SilentlyContinue }
