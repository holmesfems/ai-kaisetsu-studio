// 声（声のエンジン）まわり: 解析・音声の作成・一括作成・再生しながら作る・話者ごとの声と作り直し。
import { call } from "../io/api";
import { voicedLines } from "../logic/voice";
import { changedSpeakers, patchVoice, type SpeakerInfo, type SpeakerVoice } from "../logic/speakervoice";
import { paramFields } from "../logic/voiceengine";
import { applySynthProgress, SYNTH_UI0, type RunKind, type SynthUi } from "../logic/synthall";
import { pickAheadLines } from "../logic/playsynth";
import type { SynthProgress } from "../gen/SynthProgress";
import type { Analysis } from "../types";
import { editScript } from "./script";
import { toast, toastError, useS } from "./store";
import { toApiError } from "../logic/errors.ts";

const get = useS.getState;
const set = useS.setState;

export async function voiceApi<T = any>(path: string, body?: any): Promise<T> {
  return call("voice_api", { path, body: body ?? null });
}

/** 1 行の音声を作る（Rust が解析に入れて並びを配る）。送るのは画面の台本なので、保存を待たなくてよい。台本に無い行は null */
export async function synthLine(lineId: string): Promise<Analysis | null> {
  const s = get();
  if (!s.script) return null;
  set((st) => ({ synthBusy: new Set(st.synthBusy).add(lineId) }));
  try {
    return await call("voice_synth", { script: s.script, lineId });
  } finally {
    set((st) => {
      const b = new Set(st.synthBusy);
      b.delete(lineId);
      return { synthBusy: b };
    });
  }
}

/** 画面から頼んだ一括作成の種類と、作り直した話者（通知の文を決める。進み具合が届いたときに使う） */
let runKind: RunKind = null;
const regenNames = new Set<string>();
let synthUi: SynthUi = SYNTH_UI0;

/**
 * まだ今の調整で作っていない行を全部、Rust の声の作成の仕事に頼む（sp を渡すとその話者の行だけ）。
 * 作る順・中止・連続の失敗で止める判断は Rust。進み具合と終わったときの知らせは synth_progress で届く（onSynthProgress）。
 * 作成中に呼んでも二重には作らない（Rust が同じ行をまとめる）
 */
export async function synthAll(sp?: string): Promise<void> {
  const s = get();
  if (!s.script || (sp == null && s.synthAllRun)) return;
  if (sp == null) runKind = "all";
  else {
    if (runKind !== "all") runKind = "regen"; // 画面の一括作成が動いている間は、その知らせのまま
    regenNames.add(sp);
  }
  try {
    const n = await call("voice_synth_all", { script: s.script, sp: sp ?? null });
    if (!get().synthAllRun) {
      if (n === 0 && sp == null) toast("すべての音声を作成しました", "ok");
      if (n === 0) forgetRunKind();
    }
  } catch (e) {
    forgetRunKind();
    toastError("音声の作成を始められませんでした", e);
  }
}

function forgetRunKind() {
  runKind = null;
  regenNames.clear();
}

/** 「音声を一括作成」を中止する。今作っている行が終わったところで止まる（止める判断は Rust） */
export function stopSynthAll() {
  const r = get().synthAllRun;
  if (!r || r.stopping) return;
  set({ synthAllRun: { ...r, stopping: true } });
  call("voice_synth_cancel").catch((e) => toastError("音声の作成を中止できませんでした", e));
}

/** Rust の声の作成の進み具合（synth_progress）を、画面の進み具合・通知・失敗の知らせにする */
export function onSynthProgress(p: SynthProgress) {
  const fx = applySynthProgress(synthUi, p, runKind, [...regenNames]);
  if (!fx) return;
  synthUi = fx.ui;
  set({ synthAllRun: fx.run, playSynthN: fx.playN });
  const sc = get().script;
  const lines = new Map(sc ? voicedLines(sc).map((x) => [x.l.id, x.l.text] as const) : []);
  for (const f of fx.failures) {
    toastError(`行「${(lines.get(f.line_id) ?? "").slice(0, 16)}…」の音声を作成できませんでした`, f.error);
  }
  for (const id of fx.aheadFailed) playSynthFailed.add(id);
  if (fx.notice) toast(fx.notice.text, fx.notice.kind, fx.notice.ms);
  if (fx.ended) forgetRunKind();
  if (fx.stoppedByErrors && get().playing && !playSynthGaveUp) {
    playSynthGaveUp = true;
    // 一括の通知で理由を出したときは重ねて出さない
    if (!fx.notice) toast(`再生中の音声作成をやめました（${fx.stoppedByErrors}）`, "error", 9000);
  }
  if (fx.aheadFailed.length) pushAhead();
}

// ------------------------------------------------------------------ 再生しながら音声を作る（旧#52）
/** この再生で作れなかった行（同じ行を繰り返し頼まない） */
const playSynthFailed = new Set<string>();
let playSynthGaveUp = false;
/** 最後に Rust へ頼んだ「先の行」（同じ並びなら頼み直さない） */
let aheadKey = "";

/** 再生で声を待つかの判断に使う（読むだけ）: この再生で作れなかった行・再生中の作成をあきらめたか */
export function playSynthSkips(): { failed: ReadonlySet<string>; gaveUp: boolean } {
  return { failed: playSynthFailed, gaveUp: playSynthGaveUp };
}

/**
 * 再生中、再生位置の行とこの先の未作成の行を、近い順に Rust へ頼む（どの行を先に作るかの優先は Rust。
 * 一括より先に作る）。止まったら頼みを空にする。続けて失敗して止まった（あきらめた）ら頼まない
 */
function pushAhead() {
  const s = get();
  const on = s.playing && !!s.voice?.ok && !!s.script && !playSynthGaveUp;
  const ids = on ? pickAheadLines(s.layout, s.script!, s.t, new Set([...s.synthBusy, ...playSynthFailed])) : [];
  const key = ids.join(",");
  if (key === aheadKey) return;
  aheadKey = key;
  if (!s.script) return;
  call("voice_synth_ahead", { script: s.script, lineIds: ids }).catch((e) => {
    aheadKey = "";
    toastError("再生しながらの音声作成を頼めませんでした", e);
  });
}

// 再生が始まったら裏で作り始める。再生位置が進んだとき・並びが変わったときにも頼み直す
useS.subscribe((st, prev) => {
  if (st.playing && !prev.playing) {
    playSynthFailed.clear();
    playSynthGaveUp = false;
    aheadKey = "";
  }
  if (!st.playing && !prev.playing) return;
  if (st.playing !== prev.playing || Math.floor(st.t) !== Math.floor(prev.t) || st.layout !== prev.layout || st.voice !== prev.voice) {
    pushAhead();
  }
});

// ------------------------------------------------------------------ 話者ごとの声（トークトラックの ⚙）
/** 古い中継の知らせ（Rust の analysis::OLD_SERVER と同じ文。話者の一覧の取得が 404 のときに使う） */
export const OLD_SERVER =
  "声の中継（voice_server.py）が古いため、話者の声の設定を使えません。古い中継（台本エディタのフォルダから起動したもの）を閉じてから、AK Studio で中継を再起動してください。";

/** voice_server から、話者ごとのプリセットの声とスタイルの名前を読む */
export async function loadSpeakersInfo() {
  try {
    const r = await voiceApi<{ speakers: Record<string, SpeakerInfo>; range?: Record<string, unknown>; file?: string }>("/api/speakers");
    set({ speakersInfo: { speakers: r.speakers, range: r.range, file: r.file } });
  } catch (e) {
    const a = toApiError(e);
    set({ speakersInfo: { error: a.code === "not_found" ? OLD_SERVER : a.message } });
  }
}

/** 声を変えてから、その話者の行を作り直し始めるまでの待ち（スライダーを動かしている間は作らない） */
export const REGEN_DELAY = 1500;
let regenTimer: number | undefined;
const regenSps = new Set<string>();
/** 回を開くたびに増やす（前の回の作り直しを続けない） */
let regenGen = 0;

function scheduleRegen(sp: string) {
  regenSps.add(sp);
  clearTimeout(regenTimer);
  regenTimer = window.setTimeout(runRegen, REGEN_DELAY);
}

/** その話者の行を作り直す。続けて声を変えたときは、Rust がその話者の待っている頼みを入れ替える */
async function runRegen() {
  if (!get().voice?.ok) return; // 声のエンジンにつながったら、一括作成で作れる（行は「調整後の音声が未作成」になる）
  const sps = [...regenSps];
  regenSps.clear();
  const gen = regenGen;
  for (const sp of sps) {
    if (gen !== regenGen) break; // 回が変わった
    await synthAll(sp);
  }
}

// 話者の声が変わったら（画面・元に戻す・外のエディタや Claude の書き換え）、少し待ってからその話者の行を作り直す。
// 回を開いた・切り替えたときは作り直さない（作っていない行は「音声を一括作成」で作る）
useS.subscribe((st, prev) => {
  const a = st.script?.speakers, b = prev.script?.speakers;
  if (a === b || !st.script || !prev.script || st.project?.root !== prev.project?.root) return;
  for (const sp of changedSpeakers(a, b)) scheduleRegen(sp);
});

/** 回を開いた・切り替えたときは、前の回の作り直しの予定を捨てる（作っている途中の分は、回を開いたときに Rust が捨てる） */
export function clearRegen() {
  clearTimeout(regenTimer);
  regenTimer = undefined;
  regenSps.clear();
  regenGen++;
}

/**
 * 話者の声を変える（null の項目はプリセットに戻す）。少し待ってから、その話者の行の音声を作り直す。
 * patch を null にすると、その話者の変更を全部消す
 */

export function setSpeakerVoice(sp: string, patch: { [K in keyof SpeakerVoice]?: SpeakerVoice[K] | null } | null) {
  const base = get().speakersInfo?.speakers?.[sp]?.base;
  const range = get().speakersInfo?.range;
  const fields = range ? paramFields(range) : undefined; // 古い中継（range が無い）は VoiSona の項目
  editScript((s) => {
    const all = { ...(s.speakers || {}) };
    const v = patch ? patchVoice(all[sp], base, patch, fields) : null;
    if (v) all[sp] = v;
    else delete all[sp];
    s.speakers = all;
  });
}
