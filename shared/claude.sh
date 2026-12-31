# Claude Code 가 있는지 본다. install 이면 없을 때 공식 설치 프로그램으로 설치한다
PATH="$HOME/.local/bin:$HOME/.claude/local:$PATH:/opt/homebrew/bin:/usr/local/bin"; export PATH
if [ @INSTALL@ = 1 ] && ! command -v claude >/dev/null 2>&1; then
  f=$(mktemp) && curl -fsSL https://claude.ai/install.sh -o "$f" && bash "$f" </dev/null
  rm -f "$f"
  hash -r
fi 2>&1
if command -v claude >/dev/null 2>&1; then echo claudy-yes; else echo claudy-no; fi
