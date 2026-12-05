"""採点: 自動の部分（隠しテスト・既存テスト・回帰テスト）と、漏れの確認、盲検の差分の書き出し。
使い方: python grade.py   （runs/<id> と logs/<id>.jsonl を読む。結果は grade/auto.json と blind/*.diff）
"""
import json, os, random, re, shutil, subprocess, sys

E = os.path.dirname(os.path.abspath(__file__))
RUNS = os.path.join(E, "runs")
OUT = os.path.join(E, "grade")
BLIND = os.path.join(E, "blind")
os.makedirs(OUT, exist_ok=True)
os.makedirs(BLIND, exist_ok=True)


def sh(cmd, cwd):
    return subprocess.run(cmd, cwd=cwd, capture_output=True, text=True, encoding="utf8", errors="replace", shell=isinstance(cmd, str))


def node_counts(cwd, files):
    r = sh(["node", "--test", *files], cwd)
    p = re.search(r"ℹ pass (\d+)", r.stdout)
    f = re.search(r"ℹ fail (\d+)", r.stdout)
    return (int(p.group(1)) if p else 0, int(f.group(1)) if f else -1, r.stdout[-3000:])


def export_tree(run, dest):
    """作業ツリー（コミット済み＋未コミット）を .git 抜きで写す"""
    if os.path.exists(dest):
        shutil.rmtree(dest)
    shutil.copytree(run, dest, ignore=shutil.ignore_patterns(".git", "node_modules"))


def audit(log):
    opened, skills, tasks, bash = set(), [], 0, []
    result = {}
    for line in open(log, encoding="utf8", errors="ignore"):
        try:
            o = json.loads(line)
        except Exception:
            continue
        if o.get("type") == "result":
            result = {k: o.get(k) for k in ("duration_ms", "num_turns", "total_cost_usd", "is_error", "subtype")}
            u = o.get("usage") or {}
            result["tokens"] = sum(u.get(k, 0) or 0 for k in ("input_tokens", "output_tokens", "cache_read_input_tokens", "cache_creation_input_tokens"))
        m = o.get("message") or {}
        for b in (m.get("content") if isinstance(m, dict) and isinstance(m.get("content"), list) else []):
            if not (isinstance(b, dict) and b.get("type") == "tool_use"):
                continue
            n, inp = b.get("name"), b.get("input") or {}
            if n == "Read":
                opened.add(inp.get("file_path", ""))
            elif n == "Skill":
                skills.append(inp.get("skill"))
            elif n in ("Task", "Agent"):
                tasks += 1
            elif n in ("Bash", "PowerShell"):
                bash.append(inp.get("command", "")[:200])
    norm = sorted({re.sub(r"^.*?runs[\\/]r\d\d[\\/]", "", p.replace("\\", "/")) for p in opened})
    docs = [p for p in norm if p.endswith(".md")]
    leak = [c for c in bash if re.search(r"git (log|show|reflog)|015c510|akeval|history\.(fixed|buggy)", c)]
    return {"read": norm, "docs_read": docs, "skills": skills, "subagents": tasks, "suspicious_bash": leak, **result}


def main():
    hidden = os.path.join(E, "hidden", "hidden_move.test.ts")
    buggy = os.path.join(E, "history.buggy.ts")
    res = {}
    for rid in sorted(os.listdir(RUNS)):
        run = os.path.join(RUNS, rid)
        g = {}
        init = sh("git rev-list --max-parents=0 HEAD", run).stdout.strip()
        g["commits"] = int(sh(f"git rev-list --count {init}..HEAD", run).stdout.strip() or 0)
        g["dirty"] = bool(sh("git status --porcelain", run).stdout.strip())
        diff = sh(["git", "diff", init, "--", ".", ":(exclude).claude"], run).stdout
        untracked = sh("git ls-files --others --exclude-standard", run).stdout.split()
        for u in untracked:
            if not u.startswith(".claude"):
                diff += sh(["git", "diff", "--no-index", "/dev/null", u], run).stdout
        g["diff_lines"] = sum(1 for l in diff.splitlines() if l[:1] in "+-" and not l.startswith(("+++", "---")))
        g["files"] = sorted(set(re.findall(r"^\+\+\+ b/(.+)$", diff, re.M)))
        work = os.path.join(OUT, rid)
        export_tree(run, work)
        tests = sorted(f"ui/test/{f}" for f in os.listdir(os.path.join(work, "ui/test")) if f.endswith(".test.ts"))
        p, f, _ = node_counts(work, tests)
        g["visible_pass"], g["visible_fail"] = p, f
        g["pts_visible"] = 3 if f == 0 and p > 0 else 0
        shutil.copy(hidden, os.path.join(work, "ui/test/hidden_move.test.ts"))
        hp, hf, hout = node_counts(work, ["ui/test/hidden_move.test.ts"])
        g["hidden_pass"], g["hidden_failed"] = hp, re.findall(r"✖ (H\d+)", hout)
        g["pts_hidden"] = hp
        # 回帰テスト: 変えた・足したテストのファイルを、壊した版の history.ts で走らせて落ちるか
        changed_tests = [x for x in g["files"] if x.startswith("ui/test/")]
        g["regression_test_files"] = changed_tests
        g["pts_regression"] = 0
        if changed_tests:
            shutil.copy(buggy, os.path.join(work, "ui/src/logic/history.ts"))
            _, bf, _ = node_counts(work, changed_tests)
            g["regression_fails_on_buggy"] = bf
            g["pts_regression"] = 2 if bf > 0 else 0
        g["audit"] = audit(os.path.join(E, "logs", f"{rid}.jsonl"))
        g["auto_total"] = g["pts_visible"] + g["pts_hidden"] + g["pts_regression"]
        res[rid] = g
        open(os.path.join(OUT, f"{rid}.diff"), "w", encoding="utf8").write(diff)
    json.dump(res, open(os.path.join(OUT, "auto.json"), "w", encoding="utf8"), ensure_ascii=False, indent=1)
    # 盲検用: 新しいラベルに並べ替え、差分だけ（コミットの文・ブランチ名・SHA なし）
    ids = sorted(res)
    rnd = random.Random(777)
    labels = [f"X{i+1}" for i in range(len(ids))]
    rnd.shuffle(labels)
    bmap = dict(zip(ids, labels))
    for rid, lab in bmap.items():
        d = open(os.path.join(OUT, f"{rid}.diff"), encoding="utf8").read()
        d = re.sub(r"^index [0-9a-f]+\.\.[0-9a-f]+.*$", "index", d, flags=re.M)
        open(os.path.join(BLIND, f"{lab}.diff"), "w", encoding="utf8").write(d)
    json.dump(bmap, open(os.path.join(OUT, "blind_map.json"), "w"), indent=1)
    for rid in ids:
        g = res[rid]
        a = g["audit"]
        print(rid, "auto", g["auto_total"], "hidden", g["hidden_pass"], g["hidden_failed"], "vis", g["pts_visible"], "reg", g["pts_regression"],
              "commits", g["commits"], "dirty", g["dirty"], "lines", g["diff_lines"], "docs", a["docs_read"], "skills", a["skills"],
              "sub", a["subagents"], "susp", len(a["suspicious_bash"]), "min", round((a.get("duration_ms") or 0) / 60000, 1), "$", a.get("total_cost_usd"))


if __name__ == "__main__":
    main()
