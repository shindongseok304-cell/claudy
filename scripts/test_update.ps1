# 진짜 설치 파일로 업데이트를 끝에서 끝까지 시험한다(Windows, CI 전용. 사용자 폴더의 Claudy 를 쓴다). 인자: 설치 파일 폴더
param([string]$Rel)
$ErrorActionPreference = 'Stop'
if (-not $env:CI) { throw 'CI only' }
$ver = [regex]::Match((Get-Content server\Cargo.toml -Raw), '(?m)^version\s*=\s*"([^"]+)"').Groups[1].Value
$name = "Claudy_v${ver}_Windows.zip"; $good = (Resolve-Path (Join-Path $Rel $name)).Path
$b = Join-Path $env:RUNNER_TEMP 'updtest'; mkdir "$b\good", "$b\bad", "$b\w" | Out-Null
Copy-Item $good "$b\good\$name"
# a new version whose manager exits at once
Add-Type -AssemblyName System.IO.Compression.FileSystem; [IO.Compression.ZipFile]::ExtractToDirectory($good, "$b\w")
# the packed server must start on real Windows
[IO.Compression.ZipFile]::ExtractToDirectory("$b\w\Claudy_v${ver}_Windows\claudy-$ver-windows.mcpb", "$b\mc"); $v = [string](& "$b\mc\server\claudy.exe" --version); if ($v -ne "claudy $ver") { throw "server does not start: [$v] $LASTEXITCODE" }
Copy-Item "$b\w\Claudy_v${ver}_Windows\ClaudyManager.exe" "$b\new.exe"; Copy-Item -Force "$env:windir\System32\whoami.exe" "$b\w\Claudy_v${ver}_Windows\ClaudyManager.exe"
Push-Location "$b\w"; tar -a -cf "$b\bad\$name" "Claudy_v${ver}_Windows/ClaudyManager.exe" "Claudy_v${ver}_Windows/claudy-$ver-windows.mcpb"; Pop-Location
function Feed($zip, $out) {
  $f = @{ size = (Get-Item $zip).Length; sha256 = (Get-FileHash $zip -Algorithm SHA256).Hash }
  $j = @{ schema = 1; releases = @(@{ version = $ver; date = '2026-01-01'; notes = @('t'); files = @{ 'Windows.zip' = $f } }) } | ConvertTo-Json -Depth 8
  [IO.File]::WriteAllText($out, $j)
}
Feed "$b\good\$name" "$b\good.json"; Feed "$b\bad\$name" "$b\bad.json"
$h = "$env:USERPROFILE\Claudy"; $dot = "$env:USERPROFILE\.claudy"; $ext = "$env:APPDATA\Claude\Claude Extensions\local.claudy"
$script:bad = 0
function Check($n, $ok) { if ($ok) { "  pass $n" } else { "  FAIL $n"; $script:bad++ } }
function Scen($n, $feed, $files, $wait) {
  "== $n"
  Get-Process ClaudyManager -ErrorAction SilentlyContinue | Stop-Process -Force; Start-Sleep 1
  Remove-Item -Recurse -Force $h, $dot, $ext -ErrorAction SilentlyContinue
  mkdir "$h\server", $dot, "$ext\server" | Out-Null
  Copy-Item manager\target\debug\ClaudyManager.exe $h; Set-Content "$h\server\claudy.exe" old; Set-Content "$ext\server\claudy.exe" old
  Set-Content "$ext\manifest.json" '{"name": "claudy", "version": "0.0.1"}'
  $env:CLAUDY_TEST_CURRENT = '0.0.1'; $env:CLAUDY_TEST_FEED = $feed; $env:CLAUDY_TEST_FILES = 'file:///' + ($files -replace '\\', '/')
  Start-Process "$h\ClaudyManager.exe" -ArgumentList '--background'
  Start-Sleep $wait
  $script:log = [string](Get-Content "$h\update.log" -Raw -Encoding UTF8 -ErrorAction SilentlyContinue)
  $script:st = [string](Get-Content "$dot\update_state.json" -Raw -Encoding UTF8 -ErrorAction SilentlyContinue)
  $script:log; $script:st
  $script:old = (Get-Item "$h\server\claudy.exe").Length -lt 100; $script:oldext = (Get-Item "$ext\server\claudy.exe").Length -lt 100
  Check 'manager is running' ([bool](Get-Process ClaudyManager -ErrorAction SilentlyContinue))
}
Scen 'ok' "$b\good.json" "$b\good" 75
Check 'replaced' ($log -match 'RESULT ok' -and -not $old -and -not $oldext -and $st -match '"updated":\{' -and (Get-FileHash "$h\ClaudyManager.exe").Hash -eq (Get-FileHash "$b\new.exe").Hash)
Scen 'tamper' "$b\good.json" "$b\bad" 25
Check 'changed file refused' (-not $log -and $old -and $oldext)
Scen 'rollback' "$b\bad.json" "$b\bad" 90
Check 'rolled back' ($log -match 'RESULT rollback' -and $old -and $oldext -and (Get-FileHash "$h\ClaudyManager.exe").Hash -eq (Get-FileHash manager\target\debug\ClaudyManager.exe).Hash)
Get-Process ClaudyManager -ErrorAction SilentlyContinue | Stop-Process -Force
exit $script:bad
