// 素材クリップのトランジション（ui/src/trans.ts）の確かめ。絵の計算は Rust 側（cargo test の trans::tests）。
import { test } from "node:test";
import assert from "node:assert/strict";
import { TRANS_DEFAULT_DUR, addTransition, edgeHasTransition, normalizeTransitions, normalizeDocTransitions, prevClip, repointOnSplit, setTrans, transDur, transitionSpan } from "../src/logic/trans.ts";
import type { EditTrans } from "../src/gen/EditTrans.ts";
import type { MediaClip, ProjectDoc, Track } from "../src/types.ts";

const C = (id: string, start: number, dur: number, src = `${id}.png`): MediaClip => ({
  id, name: id, src, start, dur, src_in: 0, loop: false, x: 300, y: 540, scale: 1, opacity: 1,
  fade_in: 0, fade_out: 0, volume_db: 0, speaker: "", flip: false,
});

test("transDur: 無し・既定・クリップより長くしない", () => {
  assert.equal(transDur(undefined, 5), 0);
  assert.equal(transDur({ kind: "", dur: 1 }, 5), 0);
  assert.equal(transDur({ kind: "wipe", dur: 0 }, 5), TRANS_DEFAULT_DUR);
  assert.equal(transDur({ kind: "wipe", dur: 2 }, 0.5), 0.5);
});

test("setTrans: 付ける・変える・外す（外したらキーごと消す）", () => {
  const c = C("a", 0, 5);
  setTrans(c, "in", { kind: "slide" });
  assert.deepEqual(c.trans_in, { kind: "slide", dur: TRANS_DEFAULT_DUR, dir: "" });
  setTrans(c, "in", { dir: "right", dur: 0.5 });
  assert.deepEqual(c.trans_in, { kind: "slide", dur: 0.5, dir: "right" });
  setTrans(c, "in", { kind: "" });
  assert.ok(!("trans_in" in c));
  // JSON にしても null を出さない（Rust 側の読み込みに合わせる）
  assert.ok(!JSON.stringify(c).includes("trans_in"));
});

test("prevClip: 前に始まって一番遅く終わるもの", () => {
  const a = C("a", 0, 4), b = C("b", 1, 2), c = C("c", 4, 3);
  assert.equal(prevClip([a, b, c], c)?.id, "a");
  assert.equal(prevClip([a, b, c], a), null);
});

const T = (clips: MediaClip[], transitions?: EditTrans[]): Track => ({
  id: "t", kind: "image", name: "t", clips, hidden: false, muted: false, locked: false, volume_db: 0, ...(transitions ? { transitions } : {}),
});
const E = (kind: string, dur = 0.4, align = "center", dir = ""): EditTrans => ({ a: "a", b: "b", kind, dur, dir, align });

test("addTransition: 接していれば編集点に作る（クリップは動かさない）・既にあればそれを返す", () => {
  const a = C("a", 0, 4), b = C("b", 4, 3);
  const tr = T([a, b]);
  const r = addTransition(tr, "b", "wipe", 0.4, 30);
  assert.ok(r.ok);
  assert.deepEqual(tr.transitions, [{ a: "a", b: "b", kind: "wipe", dur: 0.4, dir: "left", align: "center" }]);
  assert.deepEqual([a.start, a.dur, b.start, b.dur], [0, 4, 4, 3]);
  assert.ok(!("trans_in" in b) && !("trans_out" in a));
  const r2 = addTransition(tr, "b", "fade", 1, 30);
  assert.ok(r2.ok && r2.et === tr.transitions![0]);
  assert.equal(tr.transitions!.length, 1);
});

test("addTransition: 向きは B の入りの向きを引き継ぐ・向きの無い種類は空", () => {
  const a = C("a", 0, 4), b = C("b", 4, 3);
  b.trans_in = { kind: "slide", dur: 0.4, dir: "up" };
  const tr = T([a, b]);
  addTransition(tr, "b", "slide", 0.4, 30);
  assert.equal(tr.transitions![0].dir, "up");
  const tr2 = T([C("a", 0, 4), C("b", 4, 3)]);
  addTransition(tr2, "b", "fade", 0.4, 30);
  assert.equal(tr2.transitions![0].dir, "");
});

test("addTransition: 重なっていれば A の終わりを B の始まりまで縮める", () => {
  const a = C("a", 0, 5), b = C("b", 4, 2);
  const tr = T([a, b]);
  const r = addTransition(tr, "b", "fade", 0.4, 30);
  assert.ok(r.ok && r.shrunk);
  assert.equal(a.dur, 4);
  assert.deepEqual([b.start, b.dur], [4, 2]);
});

test("addTransition: 離れていれば作らない・前が無ければ作らない", () => {
  const tr = T([C("a", 0, 4), C("b", 5, 3)]);
  assert.deepEqual(addTransition(tr, "b", "fade", 0.4, 30), { ok: false, error: "前のクリップと接していません" });
  assert.equal(tr.transitions, undefined);
  assert.deepEqual(addTransition(tr, "a", "fade", 0.4, 30), { ok: false, error: "同じトラックの前にクリップがありません" });
});

test("normalizeTransitions: 接していれば残す・消えたクリップなら消す・重複は後を残す", () => {
  const tr = T([C("a", 0, 4), C("b", 4, 3)], [E("fade", 0.4), E("wipe", 0.5)]);
  normalizeTransitions(tr, 30);
  assert.deepEqual(tr.transitions, [E("wipe", 0.5)]);
  const t2 = T([C("a", 0, 4)], [E("fade")]);
  normalizeTransitions(t2, 30);
  assert.equal(t2.transitions, undefined);
  assert.ok(!("trans_out" in t2.clips[0]));
});

test("normalizeTransitions: 離れたら消して A の抜け・B の入りに戻す（向きは逆）", () => {
  const a = C("a", 0, 4), b = C("b", 5, 3);
  const tr = T([a, b], [E("slide", 0.4, "center", "up")]);
  normalizeTransitions(tr, 30);
  assert.equal(tr.transitions, undefined);
  assert.deepEqual(b.trans_in, { kind: "slide", dur: 0.4, dir: "up" });
  assert.deepEqual(a.trans_out, { kind: "slide", dur: 0.4, dir: "down" });
  const p = C("p", 0, 4), q = C("q", 5, 3);
  normalizeTransitions(T([p, q], [{ ...E("fade"), a: "p", b: "q" }]), 30);
  assert.deepEqual(q.trans_in, { kind: "fade", dur: 0.4, dir: "" });
  assert.deepEqual(p.trans_out, { kind: "fade", dur: 0.4, dir: "" });
});

test("transitionSpan: 配置ごとの区間・はみ出さない", () => {
  const a = { start: 0, dur: 5 }, b = { start: 5, dur: 5 };
  assert.deepEqual(transitionSpan(E("fade", 1), a, b), [4.5, 5.5]);
  assert.deepEqual(transitionSpan(E("fade", 1, "start"), a, b), [5, 6]);
  assert.deepEqual(transitionSpan(E("fade", 1, "end"), a, b), [4, 5]);
  assert.deepEqual(transitionSpan(E("fade", 0), a, b), [5 - 0.175, 5 + 0.175]);
  assert.deepEqual(transitionSpan(E("fade", 9, "start"), a, { start: 5, dur: 2 }), [5, 7]);
  assert.deepEqual(transitionSpan(E("fade", 9), { start: 0, dur: 1 }, b), [4, 6]);
});

test("edgeHasTransition: 始まり・終わりの辺", () => {
  const tr = T([C("a", 0, 4), C("b", 4, 3)], [E("fade")]);
  assert.deepEqual(edgeHasTransition(tr, "a"), { start: false, end: true });
  assert.deepEqual(edgeHasTransition(tr, "b"), { start: true, end: false });
});

test("repointOnSplit: A を分割したら切り替えの A は右半分へ・B のものは左半分のまま", () => {
  const tr = T([C("x", 0, 4), C("b", 4, 3), C("p", -3, 3)], [
    { a: "x", b: "b", kind: "fade", dur: 0.4, dir: "", align: "center" },
    { a: "p", b: "x", kind: "wipe", dur: 0.4, dir: "left", align: "center" },
  ]);
  repointOnSplit(tr, "x", "r");
  assert.deepEqual(tr.transitions!.map((e) => [e.a, e.b]), [["r", "b"], ["p", "x"]]);
});

test("normalizeDocTransitions: A・B が別のトラックへ動いたら、あるクリップに片側ずつ戻す（切り替えは外す）", () => {
  const a = C("a", 0, 4), b = C("b", 4, 3);
  const t1 = T([a], [E("slide", 0.4, "center", "up")]);
  const t2: Track = { ...T([b]), id: "t2" };
  t1.clips = [a];
  t1.transitions = [E("slide", 0.4, "center", "up")];
  const doc = { tracks: [t1, t2], nests: {} } as unknown as ProjectDoc;
  normalizeDocTransitions(doc, 30);
  assert.equal(t1.transitions, undefined);
  assert.deepEqual(b.trans_in, { kind: "slide", dur: 0.4, dir: "up" });
  assert.deepEqual(a.trans_out, { kind: "slide", dur: 0.4, dir: "down" });
  // 両方どこにも無ければ、ただ消す
  const t3 = T([C("z", 0, 1)], [E("fade")]);
  normalizeDocTransitions({ tracks: [t3], nests: {} } as unknown as ProjectDoc, 30);
  assert.equal(t3.transitions, undefined);
});
