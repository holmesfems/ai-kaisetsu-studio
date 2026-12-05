#!/usr/bin/env bash
# 使い方: build.sh <条件 A|B|C> <出力フォルダ>
set -euo pipefail
cond=$1; out=$2
REPO=/e/video/an/an_template/studio
E=/c/tmp/akeval
BASE=f925a6d
rm -rf "$out"; mkdir -p "$out"
git -C "$REPO" archive "$BASE" | tar -x -C "$out"
cd "$out"
rm -f docs/spec/agent-text-audit.md
cp "$E/history.buggy.ts" ui/src/logic/history.ts
# 修正と一緒に足されたテスト（動かしただけ → 戻す・やり直す）を消す
python - <<'PY'
import re
p = "ui/test/history.test.ts"
s = open(p, encoding="utf8").read()
start = s.index('test("別のトラック・ブロックへ動かしただけなら')
end = s.index('test("並べ替えを戻す')
open(p, "w", encoding="utf8", newline="\n").write(s[:start] + s[end:])
PY
case $cond in
  A)
    git -C "$REPO" show main:CLAUDE.md > CLAUDE.md
    git -C "$REPO" show main:docs/architecture.md > docs/architecture.md
    mkdir -p .claude/skills && cp -r claude-plugin/ak-studio/skills/voisona-accent .claude/skills/
    ;;
  B)
    sed -i 's/（docs\/spec\/agent-text-audit.md）//' docs/architecture.md
    ;;
  C)
    rm -rf docs claude-plugin/ak-studio/skills
    printf '%s\n' '# CLAUDE.md' '' 'AK Studio — 解説動画の編集アプリ。Tauri v2（Rust）＋ React。' 'テストは npm run test:all（画面だけなら npm test）。' 'コメント・コミットメッセージは日本語。' > CLAUDE.md
    ;;
esac
git init -q
git config user.name dev
git config user.email dev@example.invalid
git config core.autocrlf false
git add -A
git commit -qm "init"
