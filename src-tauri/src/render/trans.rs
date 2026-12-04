//! 素材クリップ（立ち絵・画像・録画）の入り・抜けのトランジション（issue 旧#10）。
//!
//! プレビューも mp4 も同じ合成（Core::compose_with）を通るので、ここで「その時刻の見え方」を決めれば両方に同じように効く。
//! 動きは演出側（fxkit/fxkit.py の Sprite の enter と glitch）と同じ式にして、演出と並べても見た目が揃うようにしている。
//! 同じ式であることは見本で縛っている: 入りの曲線 `curve` は tests/fixtures/trans_curves.json（`curves_match_fixture`）、
//! 緩急は ease.json（render/ease.rs）、グリッチの乱数と画素は glitch.json（`glitch_matches_fixture`）。fxkit/test_motion.py が同じ見本を読む。
//! 走査線（media.rs の `scan_line`）だけは見た目を似せただけで、縛っていない。

use super::ease::{clamp01, ease_back, ease_in_out, ease_out, lerp};
use crate::project::{EditTrans, MediaClip, Track, Trans};
use serde::Serialize;

/// 長さが 0 以下のときの既定（秒）
pub const DEFAULT_DUR: f64 = 0.35;
/// slide で動く距離（1920x1080 の画素）
const SLIDE_DIST: f64 = 160.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dir {
    Left,
    Right,
    Up,
    Down,
}

impl Dir {
    pub fn parse(s: &str) -> Dir {
        match s {
            "right" => Dir::Right,
            "up" => Dir::Up,
            "down" => Dir::Down,
            _ => Dir::Left,
        }
    }

    /// 逆の向き
    pub fn opposite(self) -> Dir {
        match self {
            Dir::Left => Dir::Right,
            Dir::Right => Dir::Left,
            Dir::Up => Dir::Down,
            Dir::Down => Dir::Up,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Dir::Left => "left",
            Dir::Right => "right",
            Dir::Up => "up",
            Dir::Down => "down",
        }
    }

    /// その辺の向きの単位ベクトル（画面の座標。下が +y）
    fn vec(self) -> (f64, f64) {
        match self {
            Dir::Left => (-1.0, 0.0),
            Dir::Right => (1.0, 0.0),
            Dir::Up => (0.0, -1.0),
            Dir::Down => (0.0, 1.0),
        }
    }
}

/// ワイプで残す側（走査線の手前か先か）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Keep {
    /// 走り出す辺 dir から境目までを残す（入ってくる側。走査線もこちらで引く）
    Near,
    /// 境目から先を残す（編集点の切り替えで抜ける側）
    Far,
}

/// ワイプの状態。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Wipe {
    /// 境目の進み 0〜1（緩急込み）
    pub k: f64,
    /// 走査線が走り出す辺
    pub dir: Dir,
    pub keep: Keep,
    /// 境目を出す箱 [x0, y0, x1, y1]（フレームの画素）。None ならクリップ自身の箱。
    /// 編集点の切り替えでは A と B を合わせた箱（合成が入れる）
    pub frame: Option<[f64; 4]>,
}

/// ある時刻のクリップの見え方。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TransState {
    /// 不透明度（クリップの opacity・fade_in / fade_out 込み）
    pub alpha: f64,
    /// 位置のずれ（1920x1080 の画素。ネストの中ならキャンバスの画素）
    pub dx: f64,
    pub dy: f64,
    /// 倍率に掛ける値
    pub scale: f64,
    /// ワイプ（入り・抜けではクリップ自身の箱の中。編集点の切り替えでは A・B の箱を合わせた中）
    pub wipe: Option<Wipe>,
    /// グリッチの強さ（0 = 無し）
    pub glitch: f64,
}

/// トランジションの長さ（クリップより長くはしない）。画面の transDur と見本 ui_rules.json で縛っている（app/rules_fixture.rs）
pub fn trans_dur(tr: &Trans, clip_dur: f64) -> f64 {
    if tr.is_none() {
        return 0.0;
    }
    let d = if tr.dur > 0.0 { tr.dur } else { DEFAULT_DUR };
    d.min(clip_dur.max(0.0))
}

/// 入りの 1 時点の曲線（k: 0 = まだ見えていない、1 = 出きっている）。
/// 距離・向き・画像の縮め方は持たない（それは apply 側）。fxkit の `enter_curve` と同じ値になる（見本 trans_curves.json）
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Curve {
    /// 掛ける不透明度
    pub alpha: f64,
    /// 倍率に掛ける値
    pub scale: f64,
    /// slide: 動く距離のうち残っている割合 0〜1
    pub slide: f64,
    /// ワイプ: 見えている割合
    pub wipe: Option<f64>,
    /// グリッチの強さ
    pub glitch: f64,
}

impl Curve {
    /// 何もしない値（k >= 1 や、知らない kind）
    pub const IDENTITY: Curve = Curve { alpha: 1.0, scale: 1.0, slide: 0.0, wipe: None, glitch: 0.0 };
}

pub fn curve(kind: &str, k: f64) -> Curve {
    if k >= 1.0 {
        return Curve::IDENTITY;
    }
    let k = clamp01(k);
    let id = Curve::IDENTITY;
    match kind {
        "fade" => Curve { alpha: ease_out(k), ..id },
        "slide" => Curve { alpha: ease_out(k), slide: 1.0 - ease_out(k), ..id },
        "pop" => Curve { alpha: ease_out(k * 1.6), scale: lerp(0.82, 1.0, ease_back(k, 2.2)), ..id },
        "slam" => Curve { alpha: ease_out(k * 2.5), scale: lerp(1.7, 1.0, ease_out(k)), ..id },
        "wipe" => Curve { wipe: Some(ease_in_out(k)), ..id },
        "glitch" => Curve { alpha: ease_out(k * 2.0), glitch: (1.0 - k).powf(1.5), ..id },
        _ => id,
    }
}

/// k: 0 = まだ（もう）見えていない、1 = 出きっている
fn apply(st: &mut TransState, tr: &Trans, k: f64) {
    if k >= 1.0 {
        return;
    }
    let dir = Dir::parse(&tr.dir);
    let c = curve(tr.kind.as_str(), k);
    st.alpha *= c.alpha;
    st.scale *= c.scale;
    if c.slide > 0.0 {
        let (ux, uy) = dir.vec();
        st.dx += ux * c.slide * SLIDE_DIST;
        st.dy += uy * c.slide * SLIDE_DIST;
    }
    if let Some(e) = c.wipe {
        // 入りと抜けが重なる（短いクリップ）ときは、見えている方が狭い方
        match st.wipe {
            Some(w) if w.k <= e => {}
            _ => st.wipe = Some(Wipe { k: e, dir, keep: Keep::Near, frame: None }),
        }
    }
    st.glitch = st.glitch.max(c.glitch);
}

/// 時刻 t のクリップ c の見え方（クリップの外の時刻でも、端の値を返す）。
pub fn state(c: &MediaClip, t: f64) -> TransState {
    state_with(c, t, true, true)
}

/// `state` の、入り・抜けを使うか選べる版。編集点の切り替えがある辺は、その辺の trans_* も fade_* も使わない
/// （use_in = false なら trans_in と fade_in、use_out = false なら trans_out と fade_out を飛ばす）。
pub fn state_with(c: &MediaClip, t: f64, use_in: bool, use_out: bool) -> TransState {
    let mut st = TransState { alpha: c.opacity, dx: 0.0, dy: 0.0, scale: 1.0, wipe: None, glitch: 0.0 };
    // 今までのフェード（直線）
    if use_in && c.fade_in > 0.0 {
        st.alpha *= ((t - c.start) / c.fade_in).clamp(0.0, 1.0);
    }
    if use_out && c.fade_out > 0.0 {
        st.alpha *= ((c.start + c.dur - t) / c.fade_out).clamp(0.0, 1.0);
    }
    let di = if use_in { trans_dur(&c.trans_in, c.dur) } else { 0.0 };
    if di > 0.0 {
        apply(&mut st, &c.trans_in, (t - c.start) / di);
    }
    let dout = if use_out { trans_dur(&c.trans_out, c.dur) } else { 0.0 };
    if dout > 0.0 {
        apply(&mut st, &c.trans_out, (c.start + c.dur - t) / dout);
    }
    st
}

/// 編集点の切り替えの種類が有効か（空・none は無し）
pub fn edit_has_kind(et: &EditTrans) -> bool {
    !(et.kind.is_empty() || et.kind == "none")
}

/// A の終わりと B の始まりが接しているか（1 コマ以内）
pub fn adjacent(a: &MediaClip, b: &MediaClip, fps: f64) -> bool {
    let tol = if fps > 0.0 { 1.0 / fps } else { 1.0 / 30.0 };
    (a.start + a.dur - b.start).abs() <= tol + 1e-9
}

/// 切り替えの長さ（秒）。0 以下は既定。配置ごとに、どちらのクリップからもはみ出さない長さに丸める
/// （center は d/2 ≤ min(A.dur, B.dur)、start は d ≤ B.dur、end は d ≤ A.dur）。画面の `transitionSpan` と見本で縛っている
pub fn edit_dur(et: &EditTrans, a_dur: f64, b_dur: f64) -> f64 {
    let d = if et.dur > 0.0 { et.dur } else { DEFAULT_DUR };
    let (a_dur, b_dur) = (a_dur.max(0.0), b_dur.max(0.0));
    match et.align.as_str() {
        "start" => d.min(b_dur),
        "end" => d.min(a_dur),
        _ => d.min(2.0 * a_dur.min(b_dur)),
    }
}

/// 切り替えが掛かる区間 [t0, t1]（編集点 cut = B の始まり）。画面の `transitionSpan` と見本で縛っている
pub fn transition_span(et: &EditTrans, a: &MediaClip, b: &MediaClip) -> [f64; 2] {
    let cut = b.start;
    let d = edit_dur(et, a.dur, b.dur);
    match et.align.as_str() {
        "start" => [cut, cut + d],
        "end" => [cut - d, cut],
        _ => [cut - d / 2.0, cut + d / 2.0],
    }
}

/// 編集点の切り替えの時刻 t の見え方 (A, B)。区間の外（t0 未満・t1 以上）なら None。
/// A の抜け・B の入り（trans_* も fade_* も）は使わない前提で、それ以外（opacity・反対の辺のフェードなど）はクリップごとに今までどおり掛ける。
#[allow(dead_code)] // 合成は edit_state_with を使う。画面・MCP・テストの入口として残す
pub fn edit_state(et: &EditTrans, a: &MediaClip, b: &MediaClip, t: f64, _fps: f64) -> Option<(TransState, TransState)> {
    edit_state_with(et, a, b, t, true, true)
}

/// `edit_state` の、A の入り・B の抜け（それぞれ別の編集点の切り替えがあれば使わない）を選べる版
pub fn edit_state_with(et: &EditTrans, a: &MediaClip, b: &MediaClip, t: f64, a_use_in: bool, b_use_out: bool)
                       -> Option<(TransState, TransState)> {
    if !edit_has_kind(et) {
        return None;
    }
    let [t0, t1] = transition_span(et, a, b);
    if t1 <= t0 || t < t0 || t >= t1 {
        return None;
    }
    let k = ((t - t0) / (t1 - t0)).clamp(0.0, 1.0);
    let mut sa = state_with(a, t, a_use_in, false);
    let mut sb = state_with(b, t, false, b_use_out);
    let dir = Dir::parse(&et.dir);
    let b_tr = Trans { kind: et.kind.clone(), dur: 0.0, dir: et.dir.clone() };
    match et.kind.as_str() {
        "fade" => {
            // クロスフェード（A + B = 1）
            let e = ease_out(k);
            sb.alpha *= e;
            sa.alpha *= 1.0 - e;
        }
        "wipe" => {
            // 境目は 1 本。B は走り出す辺から境目まで、A は境目から先
            let e = ease_in_out(k);
            sb.wipe = Some(Wipe { k: e, dir, keep: Keep::Near, frame: None });
            sa.wipe = Some(Wipe { k: e, dir, keep: Keep::Far, frame: None });
        }
        _ => {
            // slide / pop / slam / glitch: B に入り、A に逆向きの抜け
            let a_tr = Trans { kind: et.kind.clone(), dur: 0.0, dir: dir.opposite().name().into() };
            apply(&mut sb, &b_tr, k);
            apply(&mut sa, &a_tr, 1.0 - k);
        }
    }
    Some((sa, sb))
}

/// 長さのミリ秒への丸め
fn r3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

/// 向きを使う種類か
fn has_dir(kind: &str) -> bool {
    kind == "slide" || kind == "wipe"
}

/// 切り替えを片側ずつの入り・抜けに戻した値 (B の入り, A の抜け)。種類が無ければ None。
/// 向きのある種類は B の入りに dir、A の抜けにその逆。画面の `revertOneSided` と同じ
fn one_sided(et: &EditTrans) -> Option<(Trans, Trans)> {
    if !edit_has_kind(et) {
        return None;
    }
    let dur = r3(et.dur.max(0.0));
    let (dir_in, dir_out) = if has_dir(&et.kind) {
        (et.dir.clone(), Dir::parse(&et.dir).opposite().name().to_string())
    } else {
        (String::new(), String::new())
    };
    Some((Trans { kind: et.kind.clone(), dur, dir: dir_in }, Trans { kind: et.kind.clone(), dur, dir: dir_out }))
}

/// 同じ入れ物（本体のトラック群・1 つのネストのトラック群）の中で、A か B が切り替えのあるトラックから出て別のトラックに移った切り替えを、
/// あるクリップの入り・抜けに戻して外す（両方どこにも無いものはただ消す）。画面の `revertCrossTrack` と同じ。
/// 同じトラックに A も B もあるものは触らない（その整えは normalize_transitions）
pub fn revert_cross_track(tracks: &mut [Track]) {
    let find = |tracks: &[Track], id: &str| -> Option<(usize, usize)> {
        tracks.iter().enumerate().find_map(|(ti, t)| t.clips.iter().position(|c| c.id == id).map(|ci| (ti, ci)))
    };
    for ti in 0..tracks.len() {
        if tracks[ti].transitions.is_empty() {
            continue;
        }
        let all = std::mem::take(&mut tracks[ti].transitions);
        let mut kept = vec![];
        for et in all {
            let here = |id: &str| tracks[ti].clips.iter().any(|c| c.id == id);
            if here(&et.a) && here(&et.b) {
                kept.push(et);
                continue;
            }
            let (pa, pb) = (find(tracks, &et.a), find(tracks, &et.b));
            if let Some((t_in, t_out)) = one_sided(&et) {
                if let Some((tj, ci)) = pb {
                    tracks[tj].clips[ci].trans_in = t_in;
                }
                if let Some((tj, ci)) = pa {
                    tracks[tj].clips[ci].trans_out = t_out;
                }
            }
        }
        tracks[ti].transitions = kept;
    }
}

/// トラックの切り替えを整える（編集のたびに呼ぶ。画面の `normalizeTransitions` と見本で縛っている）。
/// - A か B が無い → 切り替えを消す
/// - A と B が接していない → 切り替えを消し、A の抜けと B の入りに同じ種類・長さを付ける
///   （向きのある種類は B の入りに dir、A の抜けにその逆）
/// - 同じ (a, b) が 2 つ → 後のものを残す
pub fn normalize_transitions(track: &mut Track, fps: f64) {
    if track.transitions.is_empty() {
        return;
    }
    let all = std::mem::take(&mut track.transitions);
    let mut kept: Vec<EditTrans> = vec![];
    for (i, et) in all.iter().enumerate() {
        if all[i + 1..].iter().any(|o| o.a == et.a && o.b == et.b) {
            continue;
        }
        let ai = track.clips.iter().position(|c| c.id == et.a);
        let bi = track.clips.iter().position(|c| c.id == et.b);
        let (Some(ai), Some(bi)) = (ai, bi) else { continue };
        if ai == bi {
            continue;
        }
        if adjacent(&track.clips[ai], &track.clips[bi], fps) {
            kept.push(et.clone());
            continue;
        }
        // 離れた: 片側ずつの入り・抜けに戻す
        if let Some((t_in, t_out)) = one_sided(et) {
            track.clips[bi].trans_in = t_in;
            track.clips[ai].trans_out = t_out;
        }
    }
    track.transitions = kept;
}

/// グリッチの乱数の種（クリップとコマで決まる。同じコマなら毎回同じ絵）
pub fn seed(id: &str, frame: i64) -> u64 {
    // FNV-1a（Rust の版で変わらないように自前で）
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in id.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h ^ (frame as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15)
}

/// 決定的な乱数 [0, 1)
fn hrand(seed: u64, i: u64, tag: u64) -> f64 {
    let mut z = seed ^ i.wrapping_mul(0xbf58_476d_1ce4_e5b9) ^ tag.wrapping_mul(0x94d0_49bb_1331_11eb);
    z = z.wrapping_add(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^= z >> 31;
    (z >> 11) as f64 / (1u64 << 53) as f64
}

/// 画素の列（ch = 3 か 4）にグリッチを掛ける（横の帯をずらし、R を右・B を左へずらす）。fxkit の `glitch_pixels` と一画素まで同じ（見本 glitch.json）。
/// amt: 強さ 0〜1、unit: 素材の 1px が何画素か（fxkit の数値は 1920x1080 の画素なので、縮小したプレビューでは小さく）。
pub fn glitch(data: &mut [u8], w: u32, h: u32, ch: usize, amt: f64, unit: f64, seed: u64) {
    if amt < 0.03 || w == 0 || h == 0 {
        return;
    }
    let (w, h) = (w as usize, h as usize);
    let row = w * ch;
    let orig = data.to_vec();
    let roll = |dst: &mut [u8], src: &[u8], dx: i64| {
        // 1 行を dx 画素だけ右へ回す
        let n = w as i64;
        for x in 0..w {
            let sx = ((x as i64 - dx).rem_euclid(n)) as usize;
            dst[x * ch..x * ch + ch].copy_from_slice(&src[sx * ch..sx * ch + ch]);
        }
    };
    for i in 0..6u64 {
        if hrand(seed, i, 1) > 0.55 {
            continue;
        }
        let y0 = (hrand(seed, i, 2) * h as f64) as usize;
        let bh = (4.0 * unit + hrand(seed, i, 3) * h as f64 * 0.18).round().max(1.0) as usize;
        let dx = ((hrand(seed, i, 4) - 0.5) * 70.0 * amt * unit).round() as i64;
        if dx == 0 {
            continue;
        }
        for y in y0..(y0 + bh).min(h) {
            roll(&mut data[y * row..(y + 1) * row], &orig[y * row..(y + 1) * row], dx);
        }
    }
    // 色ずれ
    let s = (6.0 * amt * unit).round() as i64;
    if s > 0 {
        let cur = data.to_vec();
        for y in 0..h {
            for x in 0..w {
                let r = (x as i64 - s).clamp(0, w as i64 - 1) as usize;
                let b = (x as i64 + s).clamp(0, w as i64 - 1) as usize;
                data[y * row + x * ch] = cur[y * row + r * ch];
                data[y * row + x * ch + 2] = cur[y * row + b * ch + 2];
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clip(kind_in: &str, kind_out: &str) -> MediaClip {
        MediaClip {
            id: "m1".into(),
            src: "a.png".into(),
            start: 10.0,
            dur: 4.0,
            trans_in: Trans { kind: kind_in.into(), dur: 0.5, dir: String::new() },
            trans_out: Trans { kind: kind_out.into(), dur: 0.5, dir: "right".into() },
            ..Default::default()
        }
    }

    #[test]
    fn no_transition_is_identity() {
        let c = MediaClip { start: 0.0, dur: 3.0, ..Default::default() };
        let st = state(&c, 1.0);
        assert_eq!(st, TransState { alpha: 1.0, dx: 0.0, dy: 0.0, scale: 1.0, wipe: None, glitch: 0.0 });
    }

    #[test]
    fn fade_ramps_in_and_out() {
        let c = clip("fade", "fade");
        assert_eq!(state(&c, 10.0).alpha, 0.0);
        // 緩急は演出の Sprite と同じ ease_out
        assert!((state(&c, 10.25).alpha - 0.875).abs() < 1e-9);
        assert_eq!(state(&c, 12.0).alpha, 1.0);
        assert!((state(&c, 13.9).alpha - (1.0 - 0.8f64.powi(3))).abs() < 1e-9);
    }

    #[test]
    fn slide_comes_from_dir_and_leaves_toward_dir() {
        let c = clip("slide", "slide");
        let a = state(&c, 10.05);
        assert!(a.dx < -100.0 && a.dy == 0.0); // 入りは左（既定）から
        assert_eq!(state(&c, 12.0).dx, 0.0);
        assert!(state(&c, 13.95).dx > 100.0); // 抜けは右へ
    }

    #[test]
    fn pop_slam_scale() {
        assert!(state(&clip("pop", ""), 10.02).scale < 0.9);
        assert!(state(&clip("slam", ""), 10.02).scale > 1.5);
        assert_eq!(state(&clip("slam", ""), 11.0).scale, 1.0);
    }

    #[test]
    fn wipe_and_glitch() {
        let c = clip("wipe", "glitch");
        let w = state(&c, 10.25).wipe.unwrap();
        assert!((w.k - 0.5).abs() < 1e-9 && w.dir == Dir::Left && w.keep == Keep::Near && w.frame.is_none());
        assert!(state(&c, 11.0).wipe.is_none());
        assert!(state(&c, 13.95).glitch > 0.5);
        assert_eq!(state(&c, 12.0).glitch, 0.0);
    }

    fn fade_edit(dur: f64, kind: &str) -> EditTrans {
        EditTrans { a: "a".into(), b: "b".into(), kind: kind.into(), dur, dir: "left".into(), align: "center".into() }
    }

    fn ab() -> (MediaClip, MediaClip) {
        let a = MediaClip { id: "a".into(), src: "a.png".into(), start: 0.0, dur: 4.0, fade_out: 0.5, ..Default::default() };
        let b = MediaClip { id: "b".into(), src: "b.png".into(), start: 4.0, dur: 4.0, fade_in: 0.5, ..Default::default() };
        (a, b)
    }

    /// 切り替えのある辺の fade_out / fade_in は使わない: 区間の中で A + B = 1、ワイプの A（Far）は A の終わりを過ぎても出る
    #[test]
    fn edit_transition_ignores_fades_on_its_edge() {
        let (a, b) = ab();
        let et = fade_edit(1.0, "fade");
        for t in [3.5, 3.8, 4.0, 4.2, 4.49] {
            let (sa, sb) = edit_state(&et, &a, &b, t, 30.0).unwrap();
            assert!((sa.alpha + sb.alpha - 1.0).abs() < 1e-9, "t={t}: {} + {}", sa.alpha, sb.alpha);
        }
        let (sa, sb) = edit_state(&fade_edit(1.0, "wipe"), &a, &b, 4.2, 30.0).unwrap();
        assert_eq!(sa.alpha, 1.0);
        assert_eq!(sb.alpha, 1.0);
        assert_eq!(sa.wipe.unwrap().keep, Keep::Far);
        // 反対の辺のフェードは今までどおり
        let mut a2 = a.clone();
        a2.fade_in = 1.0;
        assert_eq!(state_with(&a2, 0.5, true, false).alpha, 0.5);
        assert_eq!(state_with(&a2, 3.9, true, false).alpha, 1.0);
        assert!((state_with(&a2, 3.9, true, true).alpha - 0.1 / 0.5).abs() < 1e-9);
    }

    #[test]
    fn revert_cross_track_reverts_to_the_clip_wherever_it_lives() {
        let (a, b) = ab();
        let t1 = Track { clips: vec![a.clone()], transitions: vec![fade_edit(0.4, "slide")], ..Default::default() };
        let t2 = Track { clips: vec![b.clone()], ..Default::default() };
        let mut tracks = vec![t1, t2];
        revert_cross_track(&mut tracks);
        assert!(tracks[0].transitions.is_empty());
        assert_eq!(tracks[1].clips[0].trans_in, Trans { kind: "slide".into(), dur: 0.4, dir: "left".into() });
        assert_eq!(tracks[0].clips[0].trans_out, Trans { kind: "slide".into(), dur: 0.4, dir: "right".into() });
        // どこにも無ければただ消す
        let z = MediaClip { id: "z".into(), ..Default::default() };
        let mut gone = vec![Track { clips: vec![z], transitions: vec![fade_edit(0.4, "fade")], ..Default::default() }];
        revert_cross_track(&mut gone);
        assert!(gone[0].transitions.is_empty() && gone[0].clips[0].trans_in.is_none() && gone[0].clips[0].trans_out.is_none());
        // 同じトラックに両方あれば触らない
        let mut same = vec![Track { clips: vec![a, b], transitions: vec![fade_edit(0.4, "fade")], ..Default::default() }];
        revert_cross_track(&mut same);
        assert_eq!(same[0].transitions.len(), 1);
    }

    #[test]
    fn transition_never_longer_than_clip() {
        let mut c = clip("fade", "");
        c.dur = 0.2;
        assert_eq!(trans_dur(&c.trans_in, c.dur), 0.2);
        c.trans_in.dur = 0.0;
        c.dur = 5.0;
        assert_eq!(trans_dur(&c.trans_in, c.dur), DEFAULT_DUR);
    }

    #[test]
    fn glitch_is_deterministic() {
        let base: Vec<u8> = (0..64 * 32 * 4).map(|i| (i * 7 % 251) as u8).collect();
        let (mut a, mut b) = (base.clone(), base.clone());
        glitch(&mut a, 64, 32, 4, 1.0, 1.0, seed("m1", 5));
        glitch(&mut b, 64, 32, 4, 1.0, 1.0, seed("m1", 5));
        assert_eq!(a, b);
        assert_ne!(a, base);
        let mut c = base.clone();
        glitch(&mut c, 64, 32, 4, 0.0, 1.0, seed("m1", 5));
        assert_eq!(c, base);
    }

    fn fixture(name: &str) -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name)
    }

    /// 見本と一字一句同じか（AK_UPDATE_FIXTURES=1 で作り直す）。fxkit/test_motion.py も同じ見本を読む
    fn check_fixture(name: &str, v: &serde_json::Value) {
        let text = serde_json::to_string_pretty(v).unwrap();
        if std::env::var("AK_UPDATE_FIXTURES").is_ok() {
            std::fs::write(fixture(name), &text).unwrap();
        }
        let read = std::fs::read_to_string(fixture(name)).unwrap().replace("

", "
");
        assert_eq!(read, text, "{name} が見本と違います。`AK_UPDATE_FIXTURES=1 cargo test -p ak-studio` で作り直し、`npm test`（ui_rules）/ `python tools/test_py.py fxkit`（ease・trans・glitch・script_cues）も通してください");
    }

    #[test]
    fn curves_match_fixture() {
        let ks: Vec<f64> = (0..=20).map(|i| i as f64 * 0.05).collect();
        let mut curves = serde_json::Map::new();
        for kind in ["fade", "slide", "pop", "slam", "wipe", "glitch"] {
            let rows: Vec<Curve> = ks.iter().map(|&k| curve(kind, k)).collect();
            curves.insert(kind.to_string(), serde_json::to_value(rows).unwrap());
        }
        check_fixture("trans_curves.json", &serde_json::json!({"ks": ks, "curves": curves}));
        assert_eq!(curve("fade", 1.0), Curve::IDENTITY);
        assert_eq!(curve("nope", 0.3), Curve::IDENTITY);
    }

    /// 乱数の種と、グリッチを掛けた画素（48x24 の RGBA。バイト i の値は (i * 7) % 251）
    #[test]
    fn glitch_matches_fixture() {
        use base64::Engine;
        let b64 = base64::engine::general_purpose::STANDARD;
        let seeds: Vec<_> = [("m1", 5i64), ("clip-b", 17), ("", 0), ("グリッチ", 123456)]
            .iter()
            .map(|&(id, f)| serde_json::json!({"id": id, "frame": f, "seed": seed(id, f)}))
            .collect();
        let (w, h, ch) = (48u32, 24u32, 4usize);
        let base: Vec<u8> = (0..w as usize * h as usize * ch).map(|i| (i * 7 % 251) as u8).collect();
        let cases: Vec<_> = [(1.0, 1.0, ("m1", 5i64)), (0.5, 1.0, ("m1", 5)), (0.1, 1.0, ("clip-b", 17)), (0.02, 1.0, ("m1", 5)), (1.0, 0.5, ("グリッチ", 123456))]
            .iter()
            .map(|&(amt, unit, (id, f))| {
                let sd = seed(id, f);
                let mut d = base.clone();
                glitch(&mut d, w, h, ch, amt, unit, sd);
                serde_json::json!({"amt": amt, "unit": unit, "seed": sd, "out": b64.encode(&d)})
            })
            .collect();
        assert_eq!(b64.decode(cases[3]["out"].as_str().unwrap()).unwrap(), base, "amt 0.02 は変化なし");
        assert_ne!(b64.decode(cases[0]["out"].as_str().unwrap()).unwrap(), base);
        check_fixture("glitch.json", &serde_json::json!({"w": w, "h": h, "ch": ch, "seeds": seeds, "cases": cases}));
    }

    // ---- 編集点の切り替え ----

    fn et(kind: &str, dur: f64, dir: &str, align: &str) -> EditTrans {
        EditTrans { a: "a".into(), b: "b".into(), kind: kind.into(), dur, dir: dir.into(), align: align.into() }
    }

    fn pair() -> (MediaClip, MediaClip) {
        let a = MediaClip { id: "a".into(), src: "a.png".into(), start: 0.0, dur: 5.0, ..Default::default() };
        let b = MediaClip { id: "b".into(), src: "b.png".into(), start: 5.0, dur: 5.0, ..Default::default() };
        (a, b)
    }

    #[test]
    fn edit_span_by_align() {
        let (a, b) = pair();
        assert_eq!(transition_span(&et("fade", 1.0, "", "center"), &a, &b), [4.5, 5.5]);
        assert_eq!(transition_span(&et("fade", 1.0, "", ""), &a, &b), [4.5, 5.5]);
        assert_eq!(transition_span(&et("fade", 1.0, "", "start"), &a, &b), [5.0, 6.0]);
        assert_eq!(transition_span(&et("fade", 1.0, "", "end"), &a, &b), [4.0, 5.0]);
        // 長さ 0 は既定
        let s = transition_span(&et("fade", 0.0, "", "start"), &a, &b);
        assert!((s[1] - s[0] - DEFAULT_DUR).abs() < 1e-9);
    }

    #[test]
    fn edit_span_never_longer_than_clips() {
        let (mut a, mut b) = pair();
        a.dur = 0.4;
        // center は d/2 <= min(A.dur, B.dur)
        assert!((edit_dur(&et("fade", 3.0, "", "center"), a.dur, b.dur) - 0.8).abs() < 1e-9);
        // start は B、end は A の長さまで
        assert_eq!(edit_dur(&et("fade", 3.0, "", "start"), a.dur, b.dur), 3.0);
        assert_eq!(edit_dur(&et("fade", 3.0, "", "end"), a.dur, b.dur), 0.4);
        b.dur = 0.3;
        assert_eq!(edit_dur(&et("fade", 3.0, "", "start"), a.dur, b.dur), 0.3);
        assert!((edit_dur(&et("fade", 3.0, "", "center"), a.dur, b.dur) - 0.6).abs() < 1e-9);
    }

    #[test]
    fn edit_state_none_outside_span() {
        let (a, b) = pair();
        let e = et("fade", 1.0, "", "center");
        assert!(edit_state(&e, &a, &b, 4.49, 30.0).is_none());
        assert!(edit_state(&e, &a, &b, 4.5, 30.0).is_some());
        assert!(edit_state(&e, &a, &b, 5.49, 30.0).is_some());
        assert!(edit_state(&e, &a, &b, 5.5, 30.0).is_none());
        // 種類が無ければ None
        assert!(edit_state(&et("", 1.0, "", "center"), &a, &b, 5.0, 30.0).is_none());
        // start / end の区間
        let s = et("fade", 1.0, "", "start");
        assert!(edit_state(&s, &a, &b, 4.99, 30.0).is_none() && edit_state(&s, &a, &b, 5.0, 30.0).is_some());
        let n = et("fade", 1.0, "", "end");
        assert!(edit_state(&n, &a, &b, 4.0, 30.0).is_some() && edit_state(&n, &a, &b, 5.0, 30.0).is_none());
    }

    #[test]
    fn edit_fade_is_crossfade_that_sums_to_one() {
        let (a, b) = pair();
        let e = et("fade", 1.0, "", "center");
        for i in 0..20 {
            let t = 4.5 + i as f64 * 0.05;
            let (sa, sb) = edit_state(&e, &a, &b, t, 30.0).unwrap();
            assert!((sa.alpha + sb.alpha - 1.0).abs() < 1e-9, "t={t}");
        }
        // 始まりは A だけ、終わりぎわは B だけ
        let (sa, sb) = edit_state(&e, &a, &b, 4.5, 30.0).unwrap();
        assert_eq!((sa.alpha, sb.alpha), (1.0, 0.0));
        let (sa, sb) = edit_state(&e, &a, &b, 5.499, 30.0).unwrap();
        assert!(sa.alpha < 0.01 && sb.alpha > 0.99);
    }

    #[test]
    fn edit_fade_uses_clip_opacity_and_ignores_own_out_in() {
        let (mut a, mut b) = pair();
        a.opacity = 0.5;
        a.trans_out = Trans { kind: "slam".into(), dur: 1.0, dir: String::new() };
        b.trans_in = Trans { kind: "pop".into(), dur: 1.0, dir: String::new() };
        let (sa, sb) = edit_state(&et("fade", 1.0, "", "center"), &a, &b, 5.0, 30.0).unwrap();
        // slam / pop の倍率は掛からない。opacity は掛かる
        assert_eq!((sa.scale, sb.scale), (1.0, 1.0));
        assert!((sa.alpha - 0.5 * (1.0 - ease_out(0.5))).abs() < 1e-9);
    }

    #[test]
    fn edit_wipe_shares_one_boundary() {
        let (a, b) = pair();
        let e = et("wipe", 1.0, "left", "center");
        let (sa, sb) = edit_state(&e, &a, &b, 4.5, 30.0).unwrap();
        // k=0: B は何も見えず（Near で 0）、A は全部（Far で 0）
        assert_eq!((sa.wipe.unwrap().k, sb.wipe.unwrap().k), (0.0, 0.0));
        let (sa, sb) = edit_state(&e, &a, &b, 5.0, 30.0).unwrap();
        let (wa, wb) = (sa.wipe.unwrap(), sb.wipe.unwrap());
        // A と B は同じ境目（k・向き）で、B は手前・A は先を残す
        assert!((wa.k - 0.5).abs() < 1e-9 && wa.k == wb.k && wa.dir == wb.dir && wa.dir == Dir::Left);
        assert_eq!((wb.keep, wa.keep), (Keep::Near, Keep::Far));
        // 不透明度は変えない
        assert_eq!((sa.alpha, sb.alpha), (1.0, 1.0));
        // 向き
        let (_, sb) = edit_state(&et("wipe", 1.0, "down", "center"), &a, &b, 5.0, 30.0).unwrap();
        assert_eq!(sb.wipe.unwrap().dir, Dir::Down);
    }

    #[test]
    fn edit_slide_a_leaves_opposite_side() {
        let (a, b) = pair();
        let (sa, sb) = edit_state(&et("slide", 1.0, "left", "center"), &a, &b, 4.6, 30.0).unwrap();
        // B は左から来る、A は右へ去る（今の linkSwitch と同じ向き）
        assert!(sb.dx < -100.0 && sb.alpha < 0.5);
        assert!(sa.dx > 0.0 && sa.alpha > 0.5);
        let (sa, sb) = edit_state(&et("slide", 1.0, "up", "center"), &a, &b, 4.6, 30.0).unwrap();
        assert!(sb.dy < -100.0 && sa.dy > 0.0);
    }

    #[test]
    fn edit_pop_slam_glitch_apply_both_sides() {
        let (a, b) = pair();
        let (sa, sb) = edit_state(&et("slam", 1.0, "", "center"), &a, &b, 4.52, 30.0).unwrap();
        assert!(sb.scale > 1.5 && (sa.scale - 1.0).abs() < 0.01);
        let (sa, sb) = edit_state(&et("slam", 1.0, "", "center"), &a, &b, 5.48, 30.0).unwrap();
        assert!(sa.scale > 1.5 && (sb.scale - 1.0).abs() < 0.01);
        let (sa, sb) = edit_state(&et("glitch", 1.0, "", "center"), &a, &b, 4.52, 30.0).unwrap();
        assert!(sb.glitch > 0.5 && sa.glitch < 0.01);
        let (sa, _) = edit_state(&et("glitch", 1.0, "", "center"), &a, &b, 5.48, 30.0).unwrap();
        assert!(sa.glitch > 0.5);
    }

    fn nclip(id: &str, start: f64, dur: f64) -> MediaClip {
        MediaClip { id: id.into(), src: "x.png".into(), start, dur, ..Default::default() }
    }

    fn ntrack(clips: Vec<MediaClip>, transitions: Vec<EditTrans>) -> Track {
        Track { clips, transitions, ..Default::default() }
    }

    #[test]
    fn normalize_keeps_adjacent_and_drops_missing() {
        let mut t = ntrack(vec![nclip("a", 0.0, 5.0), nclip("b", 5.0, 5.0)], vec![et("fade", 0.5, "", "center")]);
        normalize_transitions(&mut t, 30.0);
        assert_eq!(t.transitions.len(), 1);
        assert!(t.clips[0].trans_out.is_none() && t.clips[1].trans_in.is_none());
        // 1 コマまでのずれは接している
        t.clips[1].start = 5.0 + 1.0 / 30.0;
        normalize_transitions(&mut t, 30.0);
        assert_eq!(t.transitions.len(), 1);
        // B が消えた → 切り替えだけ消える
        t.clips.pop();
        normalize_transitions(&mut t, 30.0);
        assert!(t.transitions.is_empty());
        assert!(t.clips[0].trans_out.is_none());
    }

    #[test]
    fn normalize_apart_restores_one_side_each() {
        let mut t = ntrack(vec![nclip("a", 0.0, 5.0), nclip("b", 8.0, 5.0)], vec![et("wipe", 0.6, "right", "center")]);
        normalize_transitions(&mut t, 30.0);
        assert!(t.transitions.is_empty());
        assert_eq!(t.clips[1].trans_in, Trans { kind: "wipe".into(), dur: 0.6, dir: "right".into() });
        // A の抜けは逆向き
        assert_eq!(t.clips[0].trans_out, Trans { kind: "wipe".into(), dur: 0.6, dir: "left".into() });
        // 向きの無い種類は dir を付けない
        let mut t = ntrack(vec![nclip("a", 0.0, 5.0), nclip("b", 8.0, 5.0)], vec![et("fade", 0.5, "left", "center")]);
        normalize_transitions(&mut t, 30.0);
        assert_eq!(t.clips[1].trans_in.dir, "");
        assert_eq!(t.clips[0].trans_out, Trans { kind: "fade".into(), dur: 0.5, dir: String::new() });
        // 向きが空の slide は left 扱い（A の抜けは right）
        let mut t = ntrack(vec![nclip("a", 0.0, 5.0), nclip("b", 8.0, 5.0)], vec![et("slide", 0.5, "", "start")]);
        normalize_transitions(&mut t, 30.0);
        assert_eq!(t.clips[1].trans_in.dir, "");
        assert_eq!(t.clips[0].trans_out.dir, "right");
    }

    #[test]
    fn normalize_duplicate_keeps_later() {
        let mut t = ntrack(
            vec![nclip("a", 0.0, 5.0), nclip("b", 5.0, 5.0)],
            vec![et("fade", 0.5, "", "center"), et("wipe", 0.3, "left", "start")],
        );
        normalize_transitions(&mut t, 30.0);
        assert_eq!(t.transitions.len(), 1);
        assert_eq!(t.transitions[0].kind, "wipe");
    }
}
