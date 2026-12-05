// 「音声を一括作成」の見せ方（Rust の声の作成の仕事の進み具合を、画面の表示・通知・失敗の一覧にする）。旧#32
// 作る順・中止・連続の失敗で止める判断は Rust（core/synthjob.rs）。ここは届いた進み具合を表示に直すだけで、
// 声のエンジンも Tauri も呼ばないので、ここだけでテストできる
import type { SynthFailure } from "../gen/SynthFailure";
import type { SynthProgress } from "../gen/SynthProgress";
import type { KeyLike } from "./chatcancel";

export type SynthAllResult = {
  /** 作る行の数 */
  total: number;
  /** 作成できた行の数 */
  done: number;
  /** 作成できなかった行の数 */
  failed: number;
  /** 途中で止めた原因（最後まで進めたら null） */
  stopped: "cancel" | "errors" | null;
  /** 止めたときに作成しなかった残りの行の数 */
  left: number;
  /** 止まった理由（Rust の文。声のエンジンのエラーが続いたときは「声のエンジンのエラーが続いたため: …」） */
  reason?: string | null;
};

/** 一括の仕事が「動いている」か（頼んだ行がまだ残っていて、仕事が止まっていない） */
export function batchActive(p: SynthProgress): boolean {
  return p.state === "running" && p.i < p.n;
}

/** 進み具合から、一括の仕事の結果（終わったとき・止まったとき用） */
export function resultOf(p: SynthProgress): SynthAllResult {
  return { total: p.n, done: p.done, failed: p.failed, stopped: p.cause, left: Math.max(0, p.n - p.i), reason: p.reason };
}

/** 終わったときの知らせ（文と種類） */
export function synthAllNotice(r: SynthAllResult): { text: string; kind: "ok" | "info" | "error" } {
  const failed = r.failed ? `（${r.failed} 行は作成できませんでした）` : "";
  if (r.stopped === "cancel") {
    if (r.done === 0) return { text: `音声を作成する前に中止しました${failed}`, kind: "info" };
    return { text: `${r.done} 行の音声を作成して中止しました${failed}`, kind: "info" };
  }
  // 残りがあるときだけ「やめた」と知らせる（最後の行で続けて失敗したときは、失敗の数で知らせる）
  if (r.stopped === "errors" && r.left > 0) {
    const why = r.reason || "声のエンジンのエラーが続いたため";
    return { text: `${why}（残りの ${r.left} 行の音声は作成しませんでした）`, kind: "error" };
  }
  if (r.failed) return { text: `${r.done} 行の音声を作成しました${failed}`, kind: "error" };
  return { text: "すべての音声を作成しました", kind: "ok" };
}

/** 画面の一括作成の頼みの種類。画面から押した（all）・話者の声を変えたための作り直し（regen）・画面以外（Claude など。null） */
export type RunKind = "all" | "regen" | null;

/** 進み具合を受けるときに画面が持つ物 */
export type SynthUi = {
  /** 最後に受けた知らせの番号（これ以下は古いので捨てる） */
  seq: number;
  /** 前の知らせで、一括の仕事が動いていたか */
  active: boolean;
  /** 前の知らせまでに画面へ出した、作れなかった行の数 */
  shown: number;
  /** 前の知らせが、声のエンジンのエラーで止まった状態だったか（止まった瞬間だけ知らせるため） */
  erred: boolean;
};

export const SYNTH_UI0: SynthUi = { seq: 0, active: false, shown: 0, erred: false };

export type SynthEffects = {
  ui: SynthUi;
  /** 画面の進み具合（動いていなければ null） */
  run: { i: number; n: number; stopping: boolean } | null;
  /** 再生しながらの作成で待っている行の数 */
  playN: number;
  /** 一括で作れなかった行（新しく出すもの） */
  failures: SynthFailure[];
  /** 再生しながらの作成で作れなかった行 */
  aheadFailed: string[];
  /** 一括が終わった・止まったときの通知（無ければ null） */
  notice: { text: string; kind: "ok" | "info" | "error"; ms?: number } | null;
  /** 声のエンジンのエラーが続いて止まったとき、その理由（再生しながらの作成をあきらめる印にする） */
  stoppedByErrors: string | null;
  /** 一括の仕事が終わった（種類の記憶を捨ててよい） */
  ended: boolean;
};

/**
 * Rust の進み具合（synth_progress）を、画面の表示に直す。古い知らせ（番号が小さい）は null。
 * kind は、この仕事を画面のどのボタンで頼んだか（通知の文を決める）。regenNames は作り直した話者
 */
export function applySynthProgress(prev: SynthUi, p: SynthProgress, kind: RunKind, regenNames: readonly string[] = []): SynthEffects | null {
  if (p.seq <= prev.seq) return null;
  const active = batchActive(p);
  const shown = p.failures.length < prev.shown ? 0 : prev.shown; // 新しい仕事で一覧が空に戻った
  const fresh = p.failures.slice(shown);
  const ended = prev.active && !active;
  let notice: SynthEffects["notice"] = null;
  if (ended) {
    const r = resultOf(p);
    const m = synthAllNotice(r);
    if (kind === "regen") {
      // 作り直しの知らせは短く。失敗だけ知らせ、続けて声を変えたための入れ替えや中止は黙る
      if (m.kind === "error") notice = { ...m, ms: 9000 };
      else if (!r.stopped) notice = { text: `${regenNames.join("・")} の音声を作り直しました（${r.done} 行）`, kind: "ok" };
    } else if (kind === "all" || m.kind !== "ok") {
      // 画面以外（Claude など）の仕事は、うまくいったときは黙る
      notice = { ...m, ms: r.stopped ? 9000 : undefined };
    }
  }
  const erred = p.state === "stopped" && p.cause === "errors";
  const stoppedByErrors = erred && !prev.erred ? p.reason : null;
  return {
    ui: { seq: p.seq, active, shown: p.failures.length, erred },
    run: active ? { i: p.i, n: p.n, stopping: p.cause === "cancel" } : null,
    playN: p.ahead,
    failures: fresh.filter((f) => !f.ahead),
    aheadFailed: fresh.filter((f) => f.ahead).map((f) => f.line_id),
    notice,
    stoppedByErrors,
    ended,
  };
}

/**
 * Esc で一括作成を中止するか。文字を打っている欄（Esc は欄の側の操作）・Claude のチャット（送ったメッセージの取り消し）・
 * 録画を差し込む画面（Esc で閉じる）では使わない。IME の変換中は IME に任せる
 */
export function isSynthStopKey(e: KeyLike, where: { typing: boolean; inChat: boolean; nestOpen: boolean }): boolean {
  if (e.key !== "Escape" || e.isComposing || e.keyCode === 229) return false;
  if (e.ctrlKey || e.metaKey || e.shiftKey || e.altKey) return false;
  return !where.typing && !where.inChat && !where.nestOpen;
}
