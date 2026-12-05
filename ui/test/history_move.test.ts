// 3 方向の戻しで、別のトラック・ブロックへ動かしたものの戻し・やり直し（docs/spec/agent-text-audit.md の実験で、9 回中 5 回が H5 を落とした）
import { test } from "node:test";
import assert from "node:assert/strict";
import { revert3 } from "../src/logic/history.ts";

const c = (id: string, x = 0) => ({ id, x });
const T = (...tracks: [string, any[]][]) => ({ tracks: tracks.map(([id, clips]) => ({ id, clips })) });
const ids = (v: any): string[] => {
  const out: string[] = [];
  const go = (x: any) => {
    if (Array.isArray(x)) x.forEach(go);
    else if (x && typeof x === "object") {
      if (typeof x.id === "string") out.push(x.id);
      Object.values(x).forEach(go);
    }
  };
  go(v);
  return out;
};
const noDup = (v: any) => assert.equal(new Set(ids(v)).size, ids(v).length, "同じ id が 2 つある");

test("H1 別のトラックへ動かしたクリップを戻す", () => {
  const before = T(["t1", [c("x"), c("y")]], ["t2", []]);
  const after = T(["t1", [c("y")]], ["t2", [c("x")]]);
  const r = revert3(after, after, before);
  assert.deepEqual(r.value, before);
  assert.equal(r.conflicts, 0);
});

test("H2 戻した後のやり直し", () => {
  const before = T(["t1", [c("x"), c("y")]], ["t2", []]);
  const after = T(["t1", [c("y")]], ["t2", [c("x")]]);
  const u = revert3(after, after, before).value;
  assert.deepEqual(revert3(u, before, after).value, after);
});

test("H3 台本の行をブロックの間で動かして戻す", () => {
  const before = { blocks: [{ id: "b1", lines: [{ id: "l1", text: "a" }, { id: "l2", text: "b" }] }, { id: "b2", lines: [{ id: "l3", text: "c" }] }] };
  const after = { blocks: [{ id: "b1", lines: [{ id: "l2", text: "b" }] }, { id: "b2", lines: [{ id: "l3", text: "c" }, { id: "l1", text: "a" }] }] };
  assert.deepEqual(revert3(after, after, before).value, before);
});

test("H4 2 つを別々のトラックへ動かして戻す（元の並びに）", () => {
  const before = T(["t1", [c("a"), c("b"), c("c")]], ["t2", [c("d")]], ["t3", []]);
  const after = T(["t1", [c("b")]], ["t2", [c("d"), c("a")]], ["t3", [c("c")]]);
  const r = revert3(after, after, before);
  assert.deepEqual(r.value, before);
  assert.equal(r.conflicts, 0);
});

test("H5 操作で作ったトラックへ動かしたものを戻すと、トラックは消えクリップは元へ", () => {
  const before = T(["t1", [c("x"), c("y")]]);
  const after = T(["t1", [c("y")]], ["new", [c("x")]]);
  const r = revert3(after, after, before);
  assert.deepEqual(r.value, before);
});

test("H6 動かした後に外で別のクリップが変わっていても、移動だけ戻して外の変更は残す", () => {
  const before = T(["t1", [c("x"), c("y")]], ["t2", [c("z")]]);
  const after = T(["t1", [c("y")]], ["t2", [c("z"), c("x")]]);
  const cur = T(["t1", [c("y", 7)]], ["t2", [c("z", 9), c("x")]]);
  const r = revert3(cur, after, before);
  assert.deepEqual(r.value, T(["t1", [c("x"), c("y", 7)]], ["t2", [c("z", 9)]]));
  assert.equal(r.conflicts, 0);
});

test("H7 動かした先で外がそのクリップを変えていたら、2 つにせず数える", () => {
  const before = T(["t1", [c("x")]], ["t2", []]);
  const after = T(["t1", []], ["t2", [c("x")]]);
  const cur = T(["t1", []], ["t2", [c("x", 5)]]);
  const r = revert3(cur, after, before);
  noDup(r.value);
  assert.ok(ids(r.value).includes("x"), "x が消えた");
  assert.ok(r.conflicts > 0);
});

test("H8 ただ消したクリップは前の隣の後ろに戻る", () => {
  const before = T(["t1", [c("a"), c("b"), c("c")]]);
  const after = T(["t1", [c("a"), c("c")]]);
  assert.deepEqual(revert3(after, after, before).value, before);
});

test("H9 入れ子の深い所（ブロック → 行 → 部品）で動かしても戻る", () => {
  const before = { root: { groups: [{ id: "g1", items: [{ id: "i1", v: 1 }, { id: "i2", v: 2 }] }, { id: "g2", items: [] as any[] }] } };
  const after = { root: { groups: [{ id: "g1", items: [{ id: "i2", v: 2 }] }, { id: "g2", items: [{ id: "i1", v: 1 }] }] } };
  const r = revert3(after, after, before);
  assert.deepEqual(r.value, before);
  noDup(r.value);
});

test("H10 動かして戻して、やり直して、また戻す（往復で崩れない）", () => {
  const s0 = T(["t1", [c("a"), c("b")]], ["t2", [c("c")]]);
  const s1 = T(["t1", [c("b")]], ["t2", [c("a"), c("c")]]);
  let v: any = s1;
  for (let k = 0; k < 3; k++) {
    v = revert3(v, s1, s0).value;
    assert.deepEqual(v, s0, `戻し ${k}`);
    v = revert3(v, s0, s1).value;
    assert.deepEqual(v, s1, `やり直し ${k}`);
  }
});
