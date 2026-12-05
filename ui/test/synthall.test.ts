// 「音声を一括作成」の見せ方（ui/src/logic/synthall.ts）の確かめ。旧#32
// 作る順・中止・連続の失敗で止める判断は Rust（core/synthjob.rs のテスト）。ここは、Rust の進み具合を画面の表示・通知にする所
import { test } from "node:test";
import assert from "node:assert/strict";
import { SYNTH_UI0, applySynthProgress, batchActive, isSynthStopKey, resultOf, synthAllNotice, type SynthUi } from "../src/logic/synthall.ts";
import type { SynthProgress } from "../src/gen/SynthProgress.ts";

const key = (k: string, mods: Partial<{ ctrlKey: boolean; metaKey: boolean; shiftKey: boolean; altKey: boolean; isComposing: boolean; keyCode: number }> = {}) => ({
  key: k, ctrlKey: false, metaKey: false, shiftKey: false, altKey: false, ...mods,
});
const free = { typing: false, inChat: false, nestOpen: false };

let seq = 0;
/** Rust の進み具合（既定は 4 行の一括が走り始めたところ） */
const P = (o: Partial<SynthProgress> = {}): SynthProgress => ({
  seq: ++seq, state: "running", cause: null, reason: null, n: 4, i: 0, done: 0, failed: 0, ahead: 0, failures: [], busy: [], ...o,
});
const fail = (line_id: string, ahead = false) => ({ line_id, ahead, error: { code: "failed" as const, message: "応答しません", detail: "応答しません" } });
/** 進み具合を順に受けて、効果を全部返す */
function feed(ps: SynthProgress[], kind: "all" | "regen" | null = "all", names: string[] = []) {
  let ui: SynthUi = SYNTH_UI0;
  const out = [];
  for (const p of ps) {
    const fx = applySynthProgress(ui, p, kind, names);
    if (fx) {
      ui = fx.ui;
      out.push(fx);
    }
  }
  return out;
}

test("動いている間は、進み具合（i 行終えた・全部で n 行）を出す", () => {
  const [a, b] = feed([P({ n: 3, i: 0 }), P({ n: 3, i: 2, done: 2 })]);
  assert.deepEqual(a.run, { i: 0, n: 3, stopping: false });
  assert.deepEqual(b.run, { i: 2, n: 3, stopping: false });
  assert.equal(a.notice, null);
});

test("最後まで作れば、全部作成したと知らせる", () => {
  const fx = feed([P({ n: 3 }), P({ n: 3, i: 3, done: 3, state: "idle" })]);
  assert.equal(fx[1].run, null);
  assert.equal(fx[1].ended, true);
  assert.deepEqual(fx[1].notice, { text: "すべての音声を作成しました", kind: "ok", ms: undefined });
});

test("中止を押したら中止中と出し、止まったら作った数を知らせる（残りは作らない）", () => {
  const fx = feed([
    P(),
    P({ i: 1, done: 1, cause: "cancel", reason: "中止しました" }), // 作っている行が終わるまでは running
    P({ i: 1, done: 1, cause: "cancel", reason: "中止しました", state: "stopped" }),
  ]);
  assert.deepEqual(fx[1].run, { i: 1, n: 4, stopping: true });
  assert.equal(fx[2].run, null);
  assert.deepEqual(fx[2].notice, { text: "1 行の音声を作成して中止しました", kind: "info", ms: 9000 });
  assert.equal(fx[2].stoppedByErrors, null);
});

test("作る前に中止したら、その旨を知らせる", () => {
  const fx = feed([P(), P({ cause: "cancel", state: "stopped" })]);
  assert.equal(fx[1].notice?.text, "音声を作成する前に中止しました");
});

test("エラーが続いて止まったら、Rust の理由と残りの行数を通知に出す", () => {
  const reason = "声のエンジンのエラーが続いたため: タイムアウト";
  const fx = feed([
    P({ n: 5 }),
    P({ n: 5, i: 3, done: 1, failed: 2, failures: [fail("b"), fail("c")], cause: "errors", reason, state: "stopped" }),
  ]);
  assert.deepEqual(fx[1].notice, { text: `${reason}（残りの 2 行の音声は作成しませんでした）`, kind: "error", ms: 9000 });
  assert.equal(fx[1].stoppedByErrors, reason);
  assert.deepEqual(fx[1].failures.map((f) => f.line_id), ["b", "c"], "行ごとの失敗も画面に出す");
});

test("最後の行で続けて失敗しても（残りが無い）、失敗の数で知らせる", () => {
  const r = { total: 2, done: 0, failed: 2, stopped: "errors" as const, left: 0, reason: "声のエンジンのエラーが続いたため: x" };
  assert.deepEqual(synthAllNotice(r), { text: "0 行の音声を作成しました（2 行は作成できませんでした）", kind: "error" });
});

test("作れなかった行は 1 回ずつ出し、新しい仕事で一覧が空に戻ったら数え直す", () => {
  const fx = feed([
    P({ failures: [fail("a")], failed: 1 }),
    P({ failures: [fail("a"), fail("b")], failed: 2, i: 2 }),
    P({ n: 0, i: 0, state: "idle", failures: [] }),
    P({ failures: [fail("c")], failed: 1 }),
  ]);
  assert.deepEqual(fx.map((f) => f.failures.map((x) => x.line_id)), [["a"], ["b"], [], ["c"]]);
});

test("再生しながらの作成の失敗は、一括の失敗とは別に返す", () => {
  const [fx] = feed([P({ n: 0, ahead: 1, failures: [fail("x", true)] })]);
  assert.deepEqual(fx.failures, []);
  assert.deepEqual(fx.aheadFailed, ["x"]);
  assert.equal(fx.playN, 1);
  assert.equal(fx.run, null, "一括が無ければ進み具合は出さない");
});

test("止まった瞬間だけ stoppedByErrors を返す（続けて届いても 1 回）", () => {
  const stopped = { state: "stopped" as const, cause: "errors" as const, reason: "声のエンジンのエラーが続いたため: x", n: 0 };
  const fx = feed([P(stopped), P(stopped)]);
  assert.equal(fx[0].stoppedByErrors, stopped.reason);
  assert.equal(fx[1].stoppedByErrors, null);
});

test("古い知らせ（番号が小さい・同じ）は捨てる", () => {
  const older = P({ i: 0 });
  const newer = P({ i: 1 });
  assert.notEqual(applySynthProgress({ ...SYNTH_UI0, seq: older.seq }, newer, "all"), null);
  assert.equal(applySynthProgress({ ...SYNTH_UI0, seq: newer.seq }, older, "all"), null);
  assert.equal(applySynthProgress({ ...SYNTH_UI0, seq: newer.seq }, newer, "all"), null);
});

test("話者の声の作り直しの知らせは短く、失敗だけ知らせる", () => {
  const ok = feed([P(), P({ i: 4, done: 4, state: "idle" })], "regen", ["トーク1", "トーク2"]);
  assert.deepEqual(ok[1].notice, { text: "トーク1・トーク2 の音声を作り直しました（4 行）", kind: "ok" });
  // 続けて声を変えて入れ替えた（中止と同じ止まり方）なら黙る
  const cancel = feed([P(), P({ cause: "cancel", state: "stopped" })], "regen", ["トーク1"]);
  assert.equal(cancel[1].notice, null);
  const bad = feed([P(), P({ i: 4, done: 3, failed: 1, state: "idle" })], "regen", ["トーク1"]);
  assert.equal(bad[1].notice?.kind, "error");
});

test("Claude など画面以外が頼んだ仕事は、うまくいったときは通知しない（止まった・失敗は知らせる）", () => {
  const ok = feed([P(), P({ i: 4, done: 4, state: "idle" })], null);
  assert.equal(ok[1].notice, null);
  assert.equal(ok[1].ended, true);
  const bad = feed([P(), P({ i: 4, done: 3, failed: 1, state: "idle" })], null);
  assert.equal(bad[1].notice?.kind, "error");
});

test("一括が終わって再生しながらの作成だけ残っているときも、一括は終わり", () => {
  const fx = feed([P({ n: 2 }), P({ n: 2, i: 2, done: 2, ahead: 1 })]);
  assert.equal(batchActive(P({ n: 2, i: 2 })), false);
  assert.equal(fx[1].ended, true);
  assert.equal(fx[1].run, null);
});

test("結果は進み具合から作る（残りは n - i）", () => {
  assert.deepEqual(resultOf(P({ n: 5, i: 3, done: 2, failed: 1, cause: "errors", reason: "r" })), { total: 5, done: 2, failed: 1, stopped: "errors", left: 2, reason: "r" });
});

test("中止の知らせの文（作れなかった行があれば添える）", () => {
  assert.equal(synthAllNotice({ total: 4, done: 0, failed: 1, stopped: "cancel", left: 3 }).text, "音声を作成する前に中止しました（1 行は作成できませんでした）");
  assert.equal(synthAllNotice({ total: 5, done: 2, failed: 1, stopped: "cancel", left: 2 }).text, "2 行の音声を作成して中止しました（1 行は作成できませんでした）");
  assert.deepEqual(synthAllNotice({ total: 4, done: 2, failed: 2, stopped: null, left: 0 }), { text: "2 行の音声を作成しました（2 行は作成できませんでした）", kind: "error" });
});

test("Esc（修飾キーなし）で中止する", () => {
  assert.equal(isSynthStopKey(key("Escape"), free), true);
  for (const m of ["ctrlKey", "metaKey", "shiftKey", "altKey"] as const) assert.equal(isSynthStopKey(key("Escape", { [m]: true }), free), false, m);
  assert.equal(isSynthStopKey(key("Enter"), free), false);
});

test("入力欄・Claude のチャット・録画を差し込む画面・IME の変換中は、Esc で中止しない", () => {
  assert.equal(isSynthStopKey(key("Escape"), { ...free, typing: true }), false, "入力欄の Esc は欄の側に任せる");
  assert.equal(isSynthStopKey(key("Escape"), { ...free, inChat: true }), false, "チャットの Esc は送ったメッセージの取り消し");
  assert.equal(isSynthStopKey(key("Escape"), { ...free, nestOpen: true }), false, "録画を差し込む画面は Esc で閉じる");
  assert.equal(isSynthStopKey(key("Escape", { isComposing: true }), free), false);
  assert.equal(isSynthStopKey(key("Escape", { keyCode: 229 }), free), false);
});
