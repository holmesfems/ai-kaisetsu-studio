import { test } from "node:test";
import assert from "node:assert/strict";
import {
  DocSyncTracker,
  StillQueue,
  nestPreviewScale,
  shouldDrawFrame,
  shouldSkipStillDraw,
} from "../src/logic/framequeue.ts";

test("nestPreviewScale: 静止時は最大 1、再生時は最大 0.6667", () => {
  // 高解像度表示（need ≈ 1.0）
  assert.equal(nestPreviewScale(1200, 1200, 1, false), 1);
  assert.equal(nestPreviewScale(1200, 1200, 1, true), 0.6667);
  // 高 DPI（dpr=1.5）でも再生中は 0.6667 を超えない
  assert.equal(nestPreviewScale(900, 1200, 1.5, false), 1);
  assert.equal(nestPreviewScale(900, 1200, 1.5, true), 0.6667);
  // 小さい表示（need ≈ 0.4）はどちらも 0.5
  assert.equal(nestPreviewScale(480, 1200, 1, false), 0.5);
  assert.equal(nestPreviewScale(480, 1200, 1, true), 0.5);
  // 中間（need ≈ 0.6）はどちらも 0.6667
  assert.equal(nestPreviewScale(720, 1200, 1, false), 0.6667);
  assert.equal(nestPreviewScale(720, 1200, 1, true), 0.6667);
});

test("shouldDrawFrame: 静止時は最新のみ、再生時は順序逆転と停止後の遅着再生コマを捨てる", () => {
  // 静止時: 最新だけ通す
  assert.equal(shouldDrawFrame(5, 3, 5, false, 5, false), true);
  assert.equal(shouldDrawFrame(4, 3, 5, false, 5, false), false);
  // 再生中: 新しいコマは通し、順序逆転した古い到着は捨てる
  assert.equal(shouldDrawFrame(10, 9, 10, true, 5, true), true);
  assert.equal(shouldDrawFrame(11, 9, 11, true, 5, true), true);
  assert.equal(shouldDrawFrame(10, 11, 11, true, 5, true), false);
  // 再生から止めたあと（isPlayingNow=false）に遅れて着いた再生コマは捨てる
  assert.equal(shouldDrawFrame(12, 11, 12, true, 5, false), false);
  // 静止描画（stillFloorSeq=13）を頼んだあとに遅れて着いた再生コマ（12）は、仮に再再生中でも捨てる
  assert.equal(shouldDrawFrame(12, 11, 14, true, 13, true), false);
  assert.equal(shouldDrawFrame(14, 13, 14, true, 13, true), true);
});

test("StillQueue: 実行中の連続要求は最新 1 件に畳み込み、エラー後も詰まらない", async () => {
  const ran: number[] = [];
  const gates: (() => void)[] = [];
  const q = new StillQueue<number>(async (n) => {
    ran.push(n);
    await new Promise<void>((res) => gates.push(res));
    if (n === 1) throw new Error("boom");
  });

  q.enqueue(1);
  assert.equal(q.isRunning(), true);
  // 1 の実行中に 2, 3, 4 を連打 → 2・3 は捨てられ、4 だけ残る
  q.enqueue(2);
  q.enqueue(3);
  q.enqueue(4);
  assert.deepEqual(ran, [1]);

  // 1 がエラー終了しても詰まらず 4 が走る
  gates.shift()!();
  await new Promise((r) => setTimeout(r, 0));
  assert.deepEqual(ran, [1, 4]);

  // 4 の実行中に 5 を積んで clear() すると 5 は実行されない
  q.enqueue(5);
  q.clear();
  gates.shift()!();
  await new Promise((r) => setTimeout(r, 0));
  assert.deepEqual(ran, [1, 4]);
  assert.equal(q.isRunning(), false);
});

test("DocSyncTracker: タイマー中・送信中は pending、失敗後の finally で必ず解除される", async () => {
  const tr = new DocSyncTracker();
  assert.equal(tr.isPending(), false);
  tr.markQueued();
  assert.equal(tr.isPending(), true);
  tr.beginSend();
  assert.equal(tr.isPending(), true);

  // set_doc が失敗しても finally で endSend され、pending が残らない
  let bumped = 0;
  await Promise.reject(new Error("save failed"))
    .catch(() => {})
    .finally(() => {
      tr.endSend();
      bumped++;
    });
  assert.equal(tr.isPending(), false);
  assert.equal(bumped, 1);

  // キャンセル（dropPendingDocEdits）でも解除
  tr.markQueued();
  tr.clearQueued();
  assert.equal(tr.isPending(), false);
});

test("shouldSkipStillDraw: syncPending 中に doc だけ変わったときだけスキップ", () => {
  const ov = {};
  const docA = { v: 1 };
  const docB = { v: 2 };
  const prev = [1.0, false, ov, docA, 0];
  // doc だけ変化＋syncPending=true → スキップ（80ms 後の backRev 更新で 1 回だけ描く）
  assert.equal(shouldSkipStillDraw(prev, [1.0, false, ov, docB, 0], 3, true), true);
  // 外部更新（syncPending=false）→ スキップしない
  assert.equal(shouldSkipStillDraw(prev, [1.0, false, ov, docB, 0], 3, false), false);
  // t や backRev も一緒に変化 → スキップしない
  assert.equal(shouldSkipStillDraw(prev, [2.0, false, ov, docB, 0], 3, true), false);
  assert.equal(shouldSkipStillDraw(prev, [1.0, false, ov, docB, 1], 3, true), false);
  // 初回（prev=null）→ スキップしない
  assert.equal(shouldSkipStillDraw(null, [1.0, false, ov, docB, 0], 3, true), false);
});
