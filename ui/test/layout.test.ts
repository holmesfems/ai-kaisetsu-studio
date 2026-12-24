// 「詰め直す」（clearStarts）・ドラッグ（moveLineTo）と、cue とのずれ（cueDrift）の確かめ。アプリを起動せずに `npm test` で動く（Node の型の取り除きを使う）。
// セリフの並べ方・間隔の見積もり・実際の回の確かめは Rust に移した（src-tauri/src/voice/layout.rs の #[cfg(test)]）。
import { test } from "node:test";
import assert from "node:assert/strict";
import { carryGap, clearStarts, cueDrift, moveLineTo, voicedLines } from "../src/logic/voice.ts";
import type { Block, Line, Script } from "../src/types.ts";

let uid = 0;
const L = (text: string, start: number | null, sp = "トーク1"): Line => ({ id: `l${++uid}`, sp, text, start });
const B = (title: string, lines: Line[]): Block => ({ id: `b${++uid}`, file: null, title, lines, notes: "" });
const S = (blocks: Block[]): Script => ({ blocks, memo: "", voice: {}, params: {}, rev: 0 });
const ids = (s: Script) => s.blocks.map((b) => b.lines.map((l) => l.text));

test("詰め直す（clearStarts）は全部の行の開始秒を外し、前の間は残す", () => {
  const s = S([B("A", [L("a1", 0), { ...L("a2", 5), gap_before: 2 }, L(" ", 7)]), B("B", [L("b1", null)])]);
  assert.equal(clearStarts(s), 3);
  assert.deepEqual(s.blocks.flatMap((b) => b.lines.map((l) => l.start)), [null, null, null, null]);
  assert.equal(s.blocks[0].lines[1].gap_before, 2);
  assert.equal(clearStarts(s), 0);
});

// ドラッグ: 画面に出ている開始（starts）で置き場所を探す。各行 2 秒・間 0.3 秒
const make = (starts: (number | null)[] = [null, null, null, null, null]) => {
  const s = S([B("A", ["a1", "a2", "a3"].map((t, i) => L(t, starts[i]))), B("B", ["b1", "b2"].map((t, i) => L(t, starts[3 + i])))]);
  const shown = new Map(voicedLines(s).map((x, i) => [x.l.id, starts[i] ?? i * 2.3]));
  return { s, shown, id: (t: string) => s.blocks.flatMap((b) => b.lines).find((l) => l.text === t)!.id };
};

test("開始秒が全行空の台本でドラッグしても、先頭へ飛ばない", () => {
  const { s, shown, id } = make();
  // 4 行目（6.9 秒）を、5 行目（9.2 秒）より後ろの 9.5 秒へ
  moveLineTo(s, id("b1"), 9.5, shown);
  assert.deepEqual(ids(s), [["a1", "a2", "a3"], ["b2", "b1"]]);
  assert.equal(s.blocks[1].lines[1].start, 9.5);
  moveLineTo(s, id("a1"), 5, shown);
  assert.deepEqual(ids(s), [["a2", "a3", "a1"], ["b2", "b1"]]);
});

test("順番が変わらないドラッグでは、ブロックの頭の行を前のブロックへ動かさない", () => {
  const { s, shown, id } = make();
  moveLineTo(s, id("b1"), 6.95, shown);
  assert.deepEqual(ids(s), [["a1", "a2", "a3"], ["b1", "b2"]]);
  // 最初の行を動かしても順番が同じなら先頭のまま
  moveLineTo(s, id("a1"), 1, shown);
  assert.deepEqual(ids(s), [["a1", "a2", "a3"], ["b1", "b2"]]);
});

test("開始秒のある行と無い行が混じっていても、並びの位置へ移る", () => {
  const { s, shown, id } = make([0, null, null, 8, null]);
  moveLineTo(s, id("b2"), 3, shown);
  assert.deepEqual(ids(s), [["a1", "a2", "b2", "a3"], ["b1"]]);
  const e = make([1, null, null, null, null]);
  moveLineTo(e.s, e.id("a3"), 0.2, e.shown);
  assert.deepEqual(ids(e.s), [["a3", "a1", "a2"], ["b1", "b2"]]);
});

test("行頭での分割・空の行への結合でも、前の間は読み上げる行に付く", () => {
  const [head, tail] = [{ ...L("", null), gap_before: 6 }, L("a", null)];
  carryGap(head, tail);
  assert.deepEqual([head.gap_before, tail.gap_before], [undefined, 6]);
  carryGap(head, tail, true);
  assert.deepEqual([head.gap_before, tail.gap_before], [6, undefined]);
  // 途中での分割・文のある行どうしの結合では、頭の行の間のまま
  const [p, q] = [{ ...L("a", null), gap_before: 1 }, { ...L("b", null), gap_before: 2 }];
  carryGap(p, q);
  carryGap(p, q, true);
  assert.deepEqual([p.gap_before, q.gap_before], [1, 2]);
});

test("cue とのずれ", () => {
  const items = [0, 2.3, 4.6].map((start, i) => ({ line_id: `x${i}`, n: i + 1, sp: "", text: "", start, dur: 2, audio: null, block: "", key: "" }));
  assert.ok(cueDrift(items, [{ start: 0 }, { start: 2.3 }, { start: 4.62 }]).ok);
  const d = cueDrift(items, [{ start: 0 }, { start: 1.6 }, { start: 3.9 }]);
  assert.equal(d.ok, false);
  assert.equal(d.offs.length, 2);
  assert.ok(Math.abs(d.max - 0.7) < 1e-9);
  assert.equal(cueDrift(items, [{ start: 0 }, { start: 2.3 }]).ok, false); // 数が違う
});
