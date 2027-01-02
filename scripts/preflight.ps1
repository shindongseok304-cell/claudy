# 설치 전 점검. 사용: scripts/preflight.ps1 <claudy-link.exe>
# 새 PC 처럼 설정이 없을 때와 잘못된 설정이 남았을 때를 본다. 이 PC 의 설정은 건드리지 않는다
param([Parameter(Mandatory)][string]$Link)
[Console]::OutputEncoding = [Text.Encoding]::UTF8
$d = Join-Path $env:TEMP "claudy-preflight-$(Get-Date -Format yyyyMMddHHmmss)"; $fail = 0
function C($k, $a) { & $Link --dir "$d\$k" --file-secrets @a }
function Say($t, $ok) { if ($ok) { "통과  $t" } else { "실패  $t"; $script:fail = 1 } }
New-Item -ItemType Directory "$d\new", "$d\wrong" | Out-Null
C wrong @('set', 'client-id', '1-wrong.apps.googleusercontent.com') | Out-Null
foreach ($k in 'new', 'wrong') {
  $n = if ($k -eq 'new') { '설정 없음' } else { '잘못된 설정' }
  Say "${n}: 구글 로그인 단추 켜짐" ((C $k @('prepare')) -match '"google":true')
  C $k @('check'); Say "${n}: 계정 고르는 화면과 중개 서버" ($LASTEXITCODE -eq 0)
}
'사람이 볼 것: 실제 계정으로 로그인하고 「장치」에 다른 기기가 보이는지'
exit $fail
