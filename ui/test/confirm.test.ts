// 確かめのダイアログ（#38）: tauri-plugin-dialog が window.confirm を async 関数に差し替えるので、
// `if (confirm(…))` は答えを待たずに進んでしまう。ui/src では io/confirm.ts の askConfirm を await して使う。
import test from "node:test";
import assert from "node:assert/strict";
import { readdirSync, readFileSync, statSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("../src/", import.meta.url));

function walk(dir: string): string[] {
  const out: string[] = [];
  for (const name of readdirSync(dir)) {
    const p = join(dir, name);
    if (statSync(p).isDirectory()) out.push(...walk(p));
    else if (/\.tsx?$/.test(name)) out.push(p);
  }
  return out;
}

test("ui/src で window.confirm（confirm(…)）を直に呼ばない", () => {
  const bad: string[] = [];
  for (const f of walk(root)) {
    const lines = readFileSync(f, "utf8").split("\n");
    lines.forEach((l, i) => {
      // askConfirm( や dialogConfirm( は良い。単独の confirm( / window.confirm( だけを見る
      if (/(^|[^\w.])confirm\s*\(|window\.confirm\s*\(/.test(l) && !l.trim().startsWith("//")) {
        bad.push(`${f.slice(root.length)}:${i + 1}: ${l.trim()}`);
      }
    });
  }
  assert.deepEqual(bad, []);
});
