# Claude Code 가 있는지 본다. install 이면 없을 때 공식 설치 프로그램으로 설치한다
$ProgressPreference = 'SilentlyContinue'
$env:Path = "$env:USERPROFILE\.local\bin;$env:Path"
function Has { [bool](Get-Command claude -ErrorAction SilentlyContinue) }
if (@INSTALL@ -and -not (Has)) {
  powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -Command "[Console]::OutputEncoding = [Text.Encoding]::UTF8; `$ProgressPreference = 'SilentlyContinue'; [Net.ServicePointManager]::SecurityProtocol = 3072; irm https://claude.ai/install.ps1 | iex" 2>&1 | ForEach-Object { "$_" }
}
if (Has) { 'claudy-yes' } else { 'claudy-no' }
