// モニター（本体・録画枠）のコマ取得の制御。React や fetch に触れない純粋な判断だけを置く（ui/test/framequeue.test.ts で確かめる）。

/**
 * 録画枠エディタ（NestMonitor）で /frame に渡す倍率。
 * 静止時は窓の拡大表示に合わせて高精細（最大 1）、再生時は負荷を抑えるため最大 0.6667（1280×720 相当）にする（#42）。
 */
export function nestPreviewScale(dispW: number, vw: number, dpr: number, playing: boolean): number {
  const need = (dispW / Math.max(1, vw)) * (dpr || 1);
  const choices = playing ? [0.5, 0.6667] : [0.5, 0.6667, 1];
  return choices.find((x) => x >= need - 0.02) ?? choices[choices.length - 1];
}

/**
 * 到着したコマを canvas に描くべきか。
 * - 静止描画（!play）: より新しい依頼（latestSeq）が既に出ていれば捨てる
 * - 再生描画（play）: 再生が止まっている、静止描画を頼んだ床（stillFloorSeq）以前、または既に新しいコマ（drawnSeq）を描いていれば捨てる
 */
export function shouldDrawFrame(
  mySeq: number,
  drawnSeq: number,
  latestSeq: number,
  play: boolean,
  stillFloorSeq: number,
  isPlayingNow: boolean,
): boolean {
  if (!play) return mySeq >= latestSeq;
  if (!isPlayingNow) return false;
  if (mySeq <= stillFloorSeq) return false;
  return mySeq > drawnSeq;
}

/**
 * 静止中のコマ取得を最大 1 本（single-flight）に制限し、実行中に来た新しい要求は最新 1 件だけ保留して
 * 完了直後に実行する（latest-wins）。速度ドラッグ中に Rust 側のデコーダへ古い要求が滞留するのを防ぐ（#42）。
 */
export class StillQueue<T> {
  private running = false;
  private hasPending = false;
  private pending!: T;
  private readonly run: (arg: T) => Promise<void>;

  constructor(run: (arg: T) => Promise<void>) {
    this.run = run;
  }

  enqueue(arg: T) {
    if (this.running) {
      this.pending = arg;
      this.hasPending = true;
      return;
    }
    void this.drain(arg);
  }

  clear() {
    this.hasPending = false;
  }

  isRunning() {
    return this.running;
  }

  private async drain(first: T) {
    this.running = true;
    let cur = first;
    let hasCur = true;
    try {
      while (hasCur) {
        hasCur = false;
        try {
          await this.run(cur);
        } catch {
          // 失敗してもキューを止めず、最新が来ていれば次を実行する（通知は run 側で行う）
        }
        if (this.hasPending) {
          cur = this.pending;
          this.hasPending = false;
          hasCur = true;
        }
      }
    } finally {
      this.running = false;
    }
  }
}

/**
 * editDoc の送信待ち（デバウンスタイマー）と set_doc の実行中（inFlight）を追跡する。
 * Rust にまだ届いていない変更の直後に古い値で /frame を叩く 2 重リクエストを防ぐ（#42）。
 */
export class DocSyncTracker {
  private timerPending = false;
  private inFlight = 0;

  markQueued() {
    this.timerPending = true;
  }

  clearQueued() {
    this.timerPending = false;
  }

  beginSend() {
    this.timerPending = false;
    this.inFlight++;
  }

  endSend() {
    this.inFlight = Math.max(0, this.inFlight - 1);
  }

  isPending() {
    return this.timerPending || this.inFlight > 0;
  }
}

/**
 * 静止中の再描画 useEffect で、前回の描画から doc だけが変わっていて Rust への送信待ち中（syncPending）なら
 * 古い値での無駄な /frame 取得を省く（送信完了後の backRev 更新で 1 回だけ描く）。
 */
export function shouldSkipStillDraw(
  prev: readonly unknown[] | null,
  next: readonly unknown[],
  docIndex: number,
  syncPending: boolean,
): boolean {
  if (!prev || !syncPending || prev.length !== next.length) return false;
  if (Object.is(prev[docIndex], next[docIndex])) return false;
  for (let i = 0; i < next.length; i++) {
    if (i !== docIndex && !Object.is(prev[i], next[i])) return false;
  }
  return true;
}
