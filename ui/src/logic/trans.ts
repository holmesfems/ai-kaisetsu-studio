// 素材クリップ（立ち絵・画像・録画）の入り・抜けのトランジション（issue 旧#10）。
// 絵の計算は Rust（src-tauri/src/trans.rs）がプレビューと mp4 の両方でする。ここは画面で設定するための小さな道具だけ。
import type { EditTrans } from "../gen/EditTrans";
import type { MediaClip, ProjectDoc, Track, Transition } from "../types";

export const TRANS_DEFAULT_DUR = 0.35;

export const TRANS_KINDS: { k: string; label: string; help: string }[] = [
  { k: "fade", label: "フェード", help: "なめらかに現れ、消えます" },
  { k: "slide", label: "スライド", help: "指定した向きから入り、向きへ去ります（160px）" },
  { k: "pop", label: "ポップ", help: "小さく弾んで現れます（演出の enter=pop と同じ）" },
  { k: "slam", label: "スラム", help: "大きく叩きつけて現れます（演出の enter=slam と同じ）" },
  { k: "wipe", label: "ワイプ（走査線）", help: "指定した向きの辺から走査線で開き、閉じます（TitleCard と同じ）" },
  { k: "glitch", label: "グリッチ", help: "横ずれと色ずれ（演出の glitch と同じ）" },
];

export const TRANS_DIRS: { k: string; label: string }[] = [
  { k: "left", label: "左" },
  { k: "right", label: "右" },
  { k: "up", label: "上" },
  { k: "down", label: "下" },
];

/** 逆の向き */
const TRANS_OPPOSITE: Record<string, string> = { left: "right", right: "left", up: "down", down: "up" };

/** 向きを使う種類か */
export const transHasDir = (kind?: string) => kind === "slide" || kind === "wipe";

const r3 = (v: number) => Math.round(v * 1000) / 1000;

/** 実際に掛かる長さ（無しなら 0、クリップより長くはしない）。見本 ui_rules.json の trans_dur で縛っている（ui/test/rules.test.ts。Rust は trans::trans_dur） */
export function transDur(tr: Transition | undefined | null, clipDur: number): number {
  if (!tr || !tr.kind || tr.kind === "none") return 0;
  const d = tr.dur > 0 ? tr.dur : TRANS_DEFAULT_DUR;
  return Math.min(d, Math.max(0, clipDur));
}

/** 入り（in）か抜け（out）のトランジションを変える。kind を "" にすると外す */
export function setTrans(c: MediaClip, side: "in" | "out", patch: Partial<Transition>) {
  const key = side === "in" ? "trans_in" : "trans_out";
  const cur: Transition = c[key] ?? { kind: "", dur: TRANS_DEFAULT_DUR, dir: "" };
  const next: Transition = { ...cur, ...patch };
  if (!next.kind || next.kind === "none") delete c[key];
  else c[key] = { kind: next.kind, dur: r3(Math.max(0, next.dur || 0)), dir: next.dir || "" };
}

/** 同じトラックで c の前にあるクリップ（c より前に始まり、終わりが一番遅いもの） */
export function prevClip(clips: MediaClip[], c: MediaClip): MediaClip | null {
  let best: MediaClip | null = null;
  for (const x of clips) {
    if (x.id === c.id || x.start >= c.start) continue;
    if (!best || x.start + x.dur > best.start + best.dur) best = x;
  }
  return best;
}

/** 編集点の切り替えの配置 */
export const TRANS_ALIGNS: { k: string; label: string; help: string }[] = [
  { k: "center", label: "中央", help: "編集点（前のクリップの終わり）を中央にして掛けます" },
  { k: "start", label: "開始", help: "編集点から始めます（後ろのクリップの頭から）" },
  { k: "end", label: "終了", help: "編集点で終わります（前のクリップの終わりまで）" },
];

/** 種類が有効か（空・none は無し） */
const hasKind = (k?: string) => !!k && k !== "none";

/** A の終わりと B の始まりが接しているか（1 コマ以内。Rust は trans::adjacent） */
export function adjacentClips(a: { start: number; dur: number }, b: { start: number; dur: number }, fps: number): boolean {
  const tol = fps > 0 ? 1 / fps : 1 / 30;
  return Math.abs(a.start + a.dur - b.start) <= tol + 1e-9;
}

/** 切り替えの長さ（秒）。0 以下は既定。配置ごとに、どちらのクリップからもはみ出さない長さに丸める。見本 ui_rules.json の transition_span で縛っている（Rust は trans::edit_dur） */
export function editDur(et: Pick<EditTrans, "dur" | "align">, aDur: number, bDur: number): number {
  const d = et.dur > 0 ? et.dur : TRANS_DEFAULT_DUR;
  aDur = Math.max(0, aDur);
  bDur = Math.max(0, bDur);
  if (et.align === "start") return Math.min(d, bDur);
  if (et.align === "end") return Math.min(d, aDur);
  return Math.min(d, 2 * Math.min(aDur, bDur));
}

/** 切り替えが掛かる区間 [t0, t1]（編集点 cut = B の始まり。タイムラインの印にも使う）。見本 ui_rules.json の transition_span で縛っている（Rust は trans::transition_span） */
export function transitionSpan(et: Pick<EditTrans, "dur" | "align">, a: { start: number; dur: number }, b: { start: number; dur: number }): [number, number] {
  const cut = b.start;
  const d = editDur(et, a.dur, b.dur);
  if (et.align === "start") return [cut, cut + d];
  if (et.align === "end") return [cut - d, cut];
  return [cut - d / 2, cut + d / 2];
}

/** 切り替えを A の抜け・B の入りに戻す（同じ種類・長さ。向きのある種類は B の入りに dir、A の抜けにその逆）。A・B のどちらかが無ければ、ある方だけ。Rust は trans::revert_one_sided */
function revertOneSided(et: EditTrans, a?: MediaClip, b?: MediaClip) {
  if (!hasKind(et.kind)) return;
  const dur = r3(Math.max(0, et.dur));
  const hd = transHasDir(et.kind);
  if (b) b.trans_in = { kind: et.kind, dur, dir: hd ? et.dir : "" };
  if (a) a.trans_out = { kind: et.kind, dur, dir: hd ? TRANS_OPPOSITE[et.dir || "left"] ?? "right" : "" };
}

/**
 * トラックの切り替えを整える（編集のたびに呼ぶ。Rust は trans::normalize_transitions で、見本 ui_rules.json の edit_trans_normalize で縛っている）。
 * - A か B が無い → 切り替えを消す
 * - A と B が接していない → 切り替えを消し、A の抜けと B の入りに同じ種類・長さを付ける（向きのある種類は B の入りに dir、A の抜けにその逆）
 * - 同じ (a, b) が 2 つ → 後のものを残す
 * track を書き換える。
 */
export function normalizeTransitions(track: Track, fps: number) {
  const all = track.transitions;
  if (!all || all.length === 0) return;
  const kept: EditTrans[] = [];
  all.forEach((et, i) => {
    if (all.slice(i + 1).some((o) => o.a === et.a && o.b === et.b)) return;
    const a = track.clips.find((c) => c.id === et.a);
    const b = track.clips.find((c) => c.id === et.b);
    if (!a || !b || a === b) return;
    if (adjacentClips(a, b, fps)) {
      kept.push(et);
      return;
    }
    // 離れた: 片側ずつの入り・抜けに戻す
    revertOneSided(et, a, b);
  });
  if (kept.length) track.transitions = kept;
  else delete track.transitions;
}

/**
 * 同じ入れ物（本体のトラック群・1 つのネストのトラック群）の中で、A か B が切り替えのあるトラックから出て別のトラックに移ったものを、
 * 片側の入り・抜けに戻して切り替えを外す（どこにも無いクリップは触らない。切り替えは normalizeTransitions が消す）。Rust は trans::revert_cross_track
 */
export function revertCrossTrack(tracks: Track[]) {
  const find = (id: string) => {
    for (const t of tracks) {
      const c = t.clips.find((x) => x.id === id);
      if (c) return c;
    }
    return undefined;
  };
  for (const t of tracks) {
    if (!t.transitions?.length) continue;
    const kept: EditTrans[] = [];
    for (const et of t.transitions) {
      const here = t.clips.some((c) => c.id === et.a) && t.clips.some((c) => c.id === et.b);
      if (here) {
        kept.push(et);
        continue;
      }
      const a = find(et.a);
      const b = find(et.b);
      if (a || b) revertOneSided(et, a, b);
      // 両方どこにも無ければ捨てる（kept に入れない）
    }
    if (kept.length) t.transitions = kept;
    else delete t.transitions;
  }
}

/** 回のデータのすべてのトラック（本体とネストの中）の切り替えを整える。editDoc が編集のたびに呼ぶ */
export function normalizeDocTransitions(doc: ProjectDoc, fps: number) {
  revertCrossTrack(doc.tracks);
  for (const t of doc.tracks) normalizeTransitions(t, fps);
  for (const n of Object.values(doc.nests ?? {})) {
    revertCrossTrack(n.tracks);
    for (const t of n.tracks) normalizeTransitions(t, fps);
  }
}

/**
 * クリップ X を左（id を保つ）と右（rightId）に分けたあとの切り替えの付け替え（分割の編集の中で呼ぶ）。
 * a が X の切り替えは、右半分が B に接するようになるので a を右半分にする。b が X の切り替えは左半分のまま。
 */
export function repointOnSplit(track: Track, oldId: string, rightId: string) {
  for (const et of track.transitions ?? []) if (et.a === oldId) et.a = rightId;
}

export type AddTransResult = { ok: true; et: EditTrans; shrunk: boolean } | { ok: false; error: string };

/**
 * 前のクリップからの切り替え: id のクリップ（B）と、同じトラックの前のクリップ（A）の編集点に切り替えを作る。
 * - 接していれば、その編集点に作る（同じ (A, B) が既にあればそれを返す）
 * - 重なっていれば、A の終わりを B の始まりまで縮めてから作る
 * - 離れていれば作らず error を返す
 * track を書き換える。
 */
export function addTransition(track: Track, bId: string, kind: string, dur: number, fps: number, dir?: string): AddTransResult {
  const b = track.clips.find((x) => x.id === bId);
  if (!b) return { ok: false, error: "クリップが見つかりません" };
  const a = prevClip(track.clips, b);
  if (!a) return { ok: false, error: "同じトラックの前にクリップがありません" };
  const old = track.transitions?.find((x) => x.a === a.id && x.b === b.id);
  if (old) return { ok: true, et: old, shrunk: false };
  let shrunk = false;
  if (!adjacentClips(a, b, fps)) {
    if (a.start + a.dur < b.start) return { ok: false, error: "前のクリップと接していません" };
    a.dur = r3(b.start - a.start);
    shrunk = true;
  }
  const et: EditTrans = {
    a: a.id,
    b: b.id,
    kind,
    dur: r3(dur > 0 ? dur : TRANS_DEFAULT_DUR),
    dir: transHasDir(kind) ? dir ?? (b.trans_in?.dir || "left") : "",
    align: "center",
  };
  track.transitions = [...(track.transitions ?? []), et];
  return { ok: true, et, shrunk };
}

/** 切り替えを探す */
export const findTransition = (track: Track | undefined, a: string, b: string): EditTrans | undefined =>
  track?.transitions?.find((x) => x.a === a && x.b === b);

/** クリップの始まり・終わりの辺に切り替えがあるか（あれば、その辺の入り・抜けは使われない） */
export function edgeHasTransition(track: Track | undefined, clipId: string): { start: boolean; end: boolean } {
  const ts = track?.transitions ?? [];
  const ok = (e: EditTrans) => hasKind(e.kind);
  return { start: ts.some((e) => e.b === clipId && ok(e)), end: ts.some((e) => e.a === clipId && ok(e)) };
}

/** 切り替えの種類の表示名 */
export const transKindLabel = (k?: string) => TRANS_KINDS.find((x) => x.k === k)?.label ?? k ?? "";
