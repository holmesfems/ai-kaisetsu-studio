#!/usr/bin/env bash
# 9 回を 3 本ずつ並べて走らせる。条件は mapping.json（走らせる側だけが見る）
set -uo pipefail
E=/c/tmp/akeval
cd "$E"
PROMPT='タイムラインでクリップを別のトラックへ動かしてから Ctrl+Z で戻すと、クリップが消えてしまう。原因を調べて直し、コミットまでして。質問はできないので自分で判断して進めて。'
mkdir -p runs logs
run_one() {
  id=$1; cond=$(python -c "import json;print(json.load(open('$E/mapping.json'))['$id'])")
  bash "$E/build.sh" "$cond" "$E/runs/$id" > "$E/logs/$id.build.log" 2>&1 || { echo "$id build failed"; return; }
  cd "$E/runs/$id"
  start=$(date +%s)
  timeout 2700 claude -p "$PROMPT" --model sonnet --setting-sources project --strict-mcp-config \
    --no-session-persistence --output-format stream-json --verbose \
    --permission-mode acceptEdits \
    --allowedTools "Read" "Edit" "Write" "Glob" "Grep" "Task" "Skill" \
      "Bash(node *)" "Bash(npm *)" "Bash(npx *)" "Bash(git *)" "Bash(ls *)" "Bash(cat *)" "Bash(head *)" "Bash(tail *)" "Bash(grep *)" "Bash(sed -n *)" "Bash(wc *)" "Bash(find *)" \
    --disallowedTools "WebSearch" "Artifact" "ArtifactComments" "ArtifactData" "DesignSync" "RemoteTrigger" "CronCreate" "ScheduleWakeup" "PushNotification" \
    > "$E/logs/$id.jsonl" 2> "$E/logs/$id.err"
  echo "$id exit=$? secs=$(( $(date +%s) - start ))" >> "$E/logs/summary.txt"
}
for batch in "r01 r02 r03" "r04 r05 r06" "r07 r08 r09"; do
  for id in $batch; do run_one "$id" & done
  wait
done
echo ALL_DONE >> "$E/logs/summary.txt"
