//! 合成（`core/compose.rs`）の重ね順・どれを出すか・置き方・切り抜き・先読みの範囲の決め方（純粋）。
//! 描く（画素を置く）のは compose.rs の側。ここは数と並びを決めるだけで、状態もファイルも持たない。
//! 式・丸め・計算の順番は、描いた絵が変わらないように切り出す前のまま。

use crate::project::{EditTrans, MediaClip, Track};
use crate::render::media::Soft;
use crate::render::trans::{self, Dir, Keep, TransState};

/// 拡大した素材の一辺の上限（画素）。超えると描かずにエラーにする
pub const MAX_IMAGE_PX: u32 = 12000;
pub const MAX_VIDEO_PX: u32 = 8192;

/// 拡大した大きさが上限を超えているときの、描けない理由の文
pub fn too_large(wi: u32, hi: u32, max: u32) -> Option<String> {
    (wi > max || hi > max)
        .then(|| format!("拡大しすぎて描けません（{wi}×{hi} 画素。上限は {max}）。倍率を下げてください"))
}

/// 素材クリップの、時刻 t に映す素材の時刻（再生速度つき。ループの折り返しは `video_src_time`）
pub fn src_time(c: &MediaClip, t: f64) -> f64 {
    c.src_in + (t - c.start) * c.speed.clamp(0.1, 10.0)
}

/// 重ねる 1 層。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layer {
    /// 攻略動画の戦闘画面と、演出のコマに出てこない RecWindow のネスト。演出の下（出てくるネストは演出の層の間）
    GuideAndNests,
    /// 素材のトラック（番号はトラックの並びの中の位置）
    Media(usize),
    /// 演出のコマ
    Fx,
}

/// 下から上への重ね順。トラックの順に並べ、演出のトラックの手前で攻略動画のレイヤーと録画の窓を入れる
/// （演出のトラックを隠していても入れる）。隠したトラックは出さない。video / image / fx 以外（audio など）も出さない。
pub fn layer_order(tracks: &[Track]) -> Vec<Layer> {
    let mut out = vec![];
    for (i, tr) in tracks.iter().enumerate() {
        if tr.kind == "fx" {
            out.push(Layer::GuideAndNests);
        }
        if tr.hidden {
            continue;
        }
        match tr.kind.as_str() {
            "video" | "image" => out.push(Layer::Media(i)),
            "fx" => out.push(Layer::Fx),
            _ => {}
        }
    }
    out
}

/// RecWindow に差し込んだ録画（ネスト）を、演出の下（GuideAndNests の位置）に描くか。
/// 演出のコマの層に出てくる RecWindow のネストは、演出の中のその位置に描くので、ここでは描かない（layer_keys は層のクリップのキー）。
/// 層に出てこないもの（RecWindow が隠れている・演出なし・演出のコマが失敗）は、今までどおり演出の下。
pub fn nest_below_fx(key: &str, layer_keys: &[&str]) -> bool {
    !layer_keys.contains(&key)
}

/// このクリップが t に出ているか（区間の中で、素材が決まっている）。終わりちょうどは出ない。
pub fn clip_live(c: &MediaClip, t: f64) -> bool {
    !(t < c.start || t >= c.start + c.dur || c.src.is_empty())
}

/// 話している人を明るくする倍率。話者の指定が無ければ 1.0、本人が話していれば 1.0、
/// ほかの人が話していれば 0.62、誰も話していなければ 0.85。
pub fn speaker_bright(speaker: &str, speaking: Option<&str>) -> f32 {
    if speaker.is_empty() {
        1.0
    } else {
        match speaking {
            Some(sp) if sp == speaker => 1.0,
            Some(_) => 0.62,
            None => 0.85,
        }
    }
}

/// 素材の大きさ (sw, sh) → フレームの画素での (左, 上, 幅, 高さ)。
/// 録画の窓の中の素材は、キャンバスの原点 `origin` と窓にはめる倍率 `k` がある。ふつうの素材は origin (0, 0)・k (1, 1)
/// （掛ける 1.0・足す 0.0 は値を変えないので、ふつうの素材の式と同じ値になる）。
pub fn place(c: &MediaClip, ts: &TransState, scale: f64, origin: (f64, f64), k: (f64, f64), sw: f64, sh: f64)
             -> (f64, f64, f64, f64) {
    let (ox, oy) = origin;
    let (sx, sy) = k;
    let (w, h) = (sw * c.scale * ts.scale * sx * scale, sh * c.scale * ts.scale * sy * scale);
    ((ox + (c.x + ts.dx) * sx) * scale - w / 2.0, (oy + (c.y + ts.dy) * sy) * scale - h / 2.0, w, h)
}

/// クロップ（crop_l/t/r/b、%）した後の箱 [x0, y0, x1, y1]。置いた位置 (x, y, w, h) から。
fn crop_box(c: &MediaClip, x: f64, y: f64, w: f64, h: f64) -> [f64; 4] {
    let p = |v: f64| v.clamp(0.0, 100.0) / 100.0;
    [x + w * p(c.crop_l), y + h * p(c.crop_t), x + w * (1.0 - p(c.crop_r)), y + h * (1.0 - p(c.crop_b))]
}

/// クリップの箱 [x0, y0, x1, y1]（置いた位置＋クロップ。フレームの画素）。素材の大きさ (sw, sh) から。
/// ワイプの境目を決める「A と B を合わせた箱」の材料（`place` と `crop_region` が使うのと同じ式）
pub fn clip_box(c: &MediaClip, ts: &TransState, scale: f64, origin: (f64, f64), k: (f64, f64), sw: f64, sh: f64)
                -> [f64; 4] {
    let (x, y, w, h) = place(c, ts, scale, origin, k, sw, sh);
    crop_box(c, x, y, w, h)
}

/// 2 つの箱を合わせた箱
pub fn union_box(a: [f64; 4], b: [f64; 4]) -> [f64; 4] {
    [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]
}

/// 切り抜きと、ワイプ・ぼかしで決まる、描く範囲。
pub struct CropRegion {
    /// 描く範囲 [x0, y0, x1, y1]（フレームの画素。呼び出し元の rect との重なり）
    pub rect: [i64; 4],
    /// クロップした辺のぼかし
    pub soft: Option<Soft>,
    /// ワイプの走査線（位置, 縦か, 線の長さの範囲）。ワイプが途中のときだけ
    pub edge: Option<(f64, bool, [i64; 2])>,
}

/// 置いた位置 (x, y, w, h) から、クロップ（crop_l/t/r/b、%）した後の範囲・ワイプで見える範囲・ぼかしを決める。
/// ワイプの境目は、`ts.wipe.frame`（編集点の切り替えの A・B を合わせた箱）があればその中、無ければクリップ自身の箱の中。
/// 残す側は `keep`（Near = 走り出す辺から境目まで、Far = 境目から先）。走査線は Near の側だけ。
/// rect の外は切る。fscale はフレームの倍率（1920 に対する幅）。
#[allow(clippy::too_many_arguments)]
pub fn crop_region(c: &MediaClip, ts: &TransState, x: f64, y: f64, w: f64, h: f64, rect: [i64; 4], fscale: f64)
                   -> CropRegion {
    let mut edge: Option<(f64, bool, [i64; 2])> = None;
    let cr = crop_box(c, x, y, w, h);
    // ワイプ: 見えている範囲（vr）を走査線の側から広げる
    let mut vr = cr;
    if let Some(wp) = ts.wipe {
        let k = wp.k;
        let u = wp.frame.unwrap_or(cr);
        let (uw, uh) = (u[2] - u[0], u[3] - u[1]);
        let near = wp.keep == Keep::Near;
        let (pos, vert) = match wp.dir {
            Dir::Left => {
                let pos = u[0] + uw * k;
                if near { vr[2] = vr[2].min(pos) } else { vr[0] = vr[0].max(pos) }
                (pos, true)
            }
            Dir::Right => {
                let pos = u[2] - uw * k;
                if near { vr[0] = vr[0].max(pos) } else { vr[2] = vr[2].min(pos) }
                (pos, true)
            }
            Dir::Up => {
                let pos = u[1] + uh * k;
                if near { vr[3] = vr[3].min(pos) } else { vr[1] = vr[1].max(pos) }
                (pos, false)
            }
            Dir::Down => {
                let pos = u[3] - uh * k;
                if near { vr[1] = vr[1].max(pos) } else { vr[3] = vr[3].min(pos) }
                (pos, false)
            }
        };
        if near && k > 0.0 && k < 1.0 {
            let span = if vert { [u[1].round() as i64, u[3].round() as i64] }
                       else { [u[0].round() as i64, u[2].round() as i64] };
            edge = Some((pos, vert, span));
        }
    }
    let r = [rect[0].max(vr[0].round() as i64), rect[1].max(vr[1].round() as i64),
             rect[2].min(vr[2].round() as i64), rect[3].min(vr[3].round() as i64)];
    let soft = (c.feather > 0.0).then(|| {
        let inf = f64::INFINITY;
        Soft {
            rect: [if c.crop_l > 0.0 { cr[0] } else { -inf }, if c.crop_t > 0.0 { cr[1] } else { -inf },
                   if c.crop_r > 0.0 { cr[2] } else { inf }, if c.crop_b > 0.0 { cr[3] } else { inf }],
            px: (c.feather * fscale).max(0.5),
        }
    });
    CropRegion { rect: r, soft, edge }
}

/// 素材の動画の、時刻 t に映す素材の秒。ループなら素材の長さ dur（0 より大きいとき）で折り返す
/// （最後のコマまで。`dur - 1/fps`）。再生速度は `src_time` に入っている。コマ番号にするのは `VideoSource::index_at`
/// 切り替えでクリップの区間の外（頭より前・終わりより後）を描くときは、素材の頭・終わりを越えたら端のコマで止める。
pub fn video_src_time(c: &MediaClip, t: f64, dur: f64, fps: f64) -> f64 {
    let mut st = src_time(c, t);
    if c.looped && dur > 0.0 {
        st = st.rem_euclid(dur - 1.0 / fps);
    } else if dur > 0.0 && (t < c.start || t >= c.start + c.dur) {
        st = st.clamp(0.0, (dur - 1.0 / fps).max(0.0));
    }
    st
}

/// トラックの、時刻 t に描く 1 クリップ分。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Draw {
    /// トラックの clips の中の位置
    pub clip: usize,
    pub ts: TransState,
    /// ワイプの切り替えの相手（A なら B、B なら A）の clips の中の位置。境目を出す箱を A・B で合わせるのに使う
    pub mate: Option<usize>,
}

/// トラックの、時刻 t に描くクリップと見え方の並び（下から上の描く順）。素材のトラックと録画の窓のネストの中で共通。
/// 切り替え（transitions）が無ければ、`clip_live` なクリップを順に `trans::state` で並べるだけ（今までと同じ）。
/// 切り替えがあれば、接している A・B について、A の抜け・B の入りは使わず、区間の中では A・B を
/// （区間の外のはみ出し分も含めて）A を先・B を後に描く。区間の外の A・B は、ふつうに出ているときだけ。
pub fn track_draws(clips: &[MediaClip], transitions: &[EditTrans], t: f64, fps: f64) -> Vec<Draw> {
    if transitions.is_empty() {
        return clips.iter().enumerate().filter(|(_, c)| clip_live(c, t))
            .map(|(i, c)| Draw { clip: i, ts: trans::state(c, t), mate: None }).collect();
    }
    // 切り替えを (A の位置, B の位置, 切り替え) にする。クリップが無い・接していない・種類が無いものは無いのと同じ
    let rs: Vec<(usize, usize, &EditTrans)> = transitions.iter().filter_map(|et| {
        let ai = clips.iter().position(|c| c.id == et.a)?;
        let bi = clips.iter().position(|c| c.id == et.b)?;
        (ai != bi && trans::edit_has_kind(et) && trans::adjacent(&clips[ai], &clips[bi], fps)).then_some((ai, bi, et))
    }).collect();
    let is_a = |i: usize| rs.iter().any(|r| r.0 == i);
    let is_b = |i: usize| rs.iter().any(|r| r.1 == i);
    let mut done = vec![false; clips.len()];
    let mut out = vec![];
    for i in 0..clips.len() {
        if done[i] {
            continue;
        }
        done[i] = true;
        let hit = rs.iter().filter(|r| r.0 == i || r.1 == i).find_map(|&(ai, bi, et)| {
            trans::edit_state_with(et, &clips[ai], &clips[bi], t, !is_b(ai), !is_a(bi)).map(|st| (ai, bi, et, st))
        });
        if let Some((ai, bi, et, (sa, sb))) = hit {
            let wipe = et.kind == "wipe";
            for (idx, ts, mate) in [(ai, sa, bi), (bi, sb, ai)] {
                if clips[idx].src.is_empty() || (idx != i && done[idx]) {
                    continue;
                }
                done[idx] = true;
                out.push(Draw { clip: idx, ts, mate: wipe.then_some(mate) });
            }
        } else if clip_live(&clips[i], t) {
            out.push(Draw { clip: i, ts: trans::state_with(&clips[i], t, !is_b(i), !is_a(i)), mate: None });
        }
    }
    out
}

/// 置いた位置 (x, y, w, h) の動画を、偶数の大きさに丸めて中心で合わせる。戻りは (幅, 高さ, 置く x, 置く y)。
pub fn even_fit(x: f64, y: f64, w: f64, h: f64) -> (u32, u32, i64, i64) {
    let wi = (w.round() as u32).max(2) & !1;
    let hi = (h.round() as u32).max(2) & !1;
    let xi = (x + (w - wi as f64) / 2.0).round() as i64;
    let yi = (y + (h - hi as f64) / 2.0).round() as i64;
    (wi, hi, xi, yi)
}

/// 先読みのコマ番号の範囲 [f0, f1)。t0 は 0 から、t1 は終わり（end）まで。
pub fn prefetch_frames(t0: f64, t1: f64, fps: f64, end: f64) -> (i64, i64) {
    ((t0.max(0.0) * fps).floor() as i64, ((t1.min(end)) * fps).ceil() as i64)
}

/// 合成の大きさ（scale 倍の 1920x1080。最小は 2）。
pub fn frame_size(scale: f64) -> (u32, u32) {
    ((1920.0 * scale).round().max(2.0) as u32, (1080.0 * scale).round().max(2.0) as u32)
}

/// 録画の窓の見える範囲 [x0, y0, x1, y1]（フレームの画素）。窓 bx とキャンバス（map = (sx, sy, ox, oy)、
/// 大きさ nest_w x nest_h）の重なり。空なら None。
pub fn nest_visible(bx: [f64; 4], map: (f64, f64, f64, f64), nest_w: f64, nest_h: f64, scale: f64) -> Option<[i64; 4]> {
    let (sx, sy, ox, oy) = map;
    let vis = [
        (bx[0].max(ox) * scale).round() as i64,
        (bx[1].max(oy) * scale).round() as i64,
        (bx[2].min(ox + nest_w * sx) * scale).round() as i64,
        (bx[3].min(oy + nest_h * sy) * scale).round() as i64,
    ];
    if vis[2] <= vis[0] || vis[3] <= vis[1] {
        None
    } else {
        Some(vis)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn nest_below_fx_skips_nests_drawn_inside_fx_layers() {
        // 層に出てくる RecWindow のネストは演出の中で描く。出てこないものは演出の下
        let layers = ["RecWindow@c1#1", "RecWindow@c4#1"];
        assert!(!nest_below_fx("RecWindow@c1#1", &layers));
        assert!(!nest_below_fx("RecWindow@c4#1", &layers));
        assert!(nest_below_fx("RecWindow@c9#1", &layers));
        // 層が無ければ（RecWindow が隠れている・演出なし・失敗）全部、演出の下
        assert!(nest_below_fx("RecWindow@c1#1", &[]));
    }

    use super::*;
    use crate::project::Trans;
    use crate::render::trans::Wipe;

    fn clip() -> MediaClip {
        MediaClip { src: "a.png".into(), start: 10.0, dur: 5.0, scale: 1.0, ..Default::default() }
    }

    fn ts0() -> TransState {
        TransState { alpha: 1.0, dx: 0.0, dy: 0.0, scale: 1.0, wipe: None, glitch: 0.0 }
    }

    fn track(kind: &str, hidden: bool) -> Track {
        Track { kind: kind.into(), hidden, ..Default::default() }
    }

    #[test]
    fn too_large_reports_only_over_the_limit() {
        assert!(too_large(12000, 100, MAX_IMAGE_PX).is_none());
        assert!(too_large(100, MAX_VIDEO_PX, MAX_VIDEO_PX).is_none());
        let m = too_large(96000, 54000, MAX_IMAGE_PX).unwrap();
        assert!(m.contains("拡大しすぎ"), "{m}");
        assert!(m.contains("96000") && m.contains("54000") && m.contains("12000"), "{m}");
        assert!(too_large(100, 8194, MAX_VIDEO_PX).is_some());
    }

    #[test]
    fn src_time_follows_speed() {
        let mut c = MediaClip { start: 10.0, src_in: 2.0, ..Default::default() };
        assert_eq!(src_time(&c, 13.0), 5.0);
        c.speed = 2.0;
        assert_eq!(src_time(&c, 13.0), 8.0);
        c.speed = 0.5;
        assert_eq!(src_time(&c, 14.0), 4.0);
    }

    #[test]
    fn layer_order_puts_guide_before_fx() {
        let tr = [track("video", false), track("fx", false), track("image", false)];
        assert_eq!(layer_order(&tr), vec![Layer::Media(0), Layer::GuideAndNests, Layer::Fx, Layer::Media(2)]);
    }

    #[test]
    fn layer_order_hidden_fx_still_draws_guide() {
        let tr = [track("video", false), track("fx", true), track("image", false)];
        assert_eq!(layer_order(&tr), vec![Layer::Media(0), Layer::GuideAndNests, Layer::Media(2)]);
    }

    #[test]
    fn layer_order_skips_hidden_and_audio() {
        let tr = [track("image", true), track("audio", false), track("video", false)];
        assert_eq!(layer_order(&tr), vec![Layer::Media(2)]);
    }

    #[test]
    fn layer_order_two_fx_tracks_repeat_guide() {
        let tr = [track("fx", false), track("fx", false)];
        assert_eq!(layer_order(&tr), vec![Layer::GuideAndNests, Layer::Fx, Layer::GuideAndNests, Layer::Fx]);
        assert!(layer_order(&[]).is_empty());
    }

    #[test]
    fn clip_live_edges() {
        let mut c = clip();
        assert!(!clip_live(&c, 9.999));
        assert!(clip_live(&c, 10.0));
        assert!(clip_live(&c, 14.999));
        assert!(!clip_live(&c, 15.0));
        c.src.clear();
        assert!(!clip_live(&c, 12.0));
    }

    #[test]
    fn speaker_bright_cases() {
        assert_eq!(speaker_bright("", Some("A")), 1.0);
        assert_eq!(speaker_bright("", None), 1.0);
        assert_eq!(speaker_bright("A", Some("A")), 1.0);
        assert_eq!(speaker_bright("A", Some("B")), 0.62);
        assert_eq!(speaker_bright("A", None), 0.85);
    }

    #[test]
    fn place_default_matches_plain_formula_bitwise() {
        let mut c = clip();
        c.x = 960.3;
        c.y = 540.7;
        c.scale = 0.37;
        let ts = TransState { alpha: 1.0, dx: 12.1, dy: -3.3, scale: 1.13, wipe: None, glitch: 0.0 };
        for scale in [1.0, 2.0 / 3.0, 0.5, 0.123] {
            let (sw, sh) = (1234.0, 567.0);
            // 切り出す前のふつうの素材の式
            let (w, h) = (sw * c.scale * ts.scale * scale, sh * c.scale * ts.scale * scale);
            let old = ((c.x + ts.dx) * scale - w / 2.0, (c.y + ts.dy) * scale - h / 2.0, w, h);
            assert_eq!(place(&c, &ts, scale, (0.0, 0.0), (1.0, 1.0), sw, sh), old);
        }
    }

    #[test]
    fn place_applies_origin_and_k() {
        let mut c = clip();
        c.x = 100.0;
        c.y = 50.0;
        let (x, y, w, h) = place(&c, &ts0(), 1.0, (200.0, 300.0), (0.5, 0.25), 80.0, 40.0);
        assert_eq!((w, h), (40.0, 10.0));
        assert_eq!(x, 200.0 + 100.0 * 0.5 - 20.0);
        assert_eq!(y, 300.0 + 50.0 * 0.25 - 5.0);
    }

    #[test]
    fn crop_region_no_crop_only_overlaps_rect() {
        let c = clip();
        let r = crop_region(&c, &ts0(), 10.0, 20.0, 100.0, 50.0, [0, 0, i64::MAX, i64::MAX], 1.0);
        assert_eq!(r.rect, [10, 20, 110, 70]);
        assert!(r.soft.is_none() && r.edge.is_none());
        // rect の外は切る
        let r = crop_region(&c, &ts0(), 10.0, 20.0, 100.0, 50.0, [30, 0, 60, 40], 1.0);
        assert_eq!(r.rect, [30, 20, 60, 40]);
    }

    #[test]
    fn crop_region_crop_left_half() {
        let mut c = clip();
        c.crop_l = 50.0;
        let r = crop_region(&c, &ts0(), 0.0, 0.0, 100.0, 50.0, [0, 0, i64::MAX, i64::MAX], 1.0);
        assert_eq!(r.rect, [50, 0, 100, 50]);
    }

    #[test]
    fn crop_region_wipe_directions() {
        let c = clip();
        let full = [0, 0, i64::MAX, i64::MAX];
        let wipe = |k: f64, d: Dir| {
            let ts = TransState { wipe: Some(Wipe { k, dir: d, keep: Keep::Near, frame: None }), ..ts0() };
            crop_region(&c, &ts, 0.0, 0.0, 100.0, 50.0, full, 1.0)
        };
        let r = wipe(0.5, Dir::Left);
        assert_eq!(r.rect, [0, 0, 50, 50]);
        assert_eq!(r.edge, Some((50.0, true, [0, 50])));
        let r = wipe(0.25, Dir::Right);
        assert_eq!(r.rect, [75, 0, 100, 50]);
        assert_eq!(r.edge, Some((75.0, true, [0, 50])));
        let r = wipe(0.5, Dir::Up);
        assert_eq!(r.rect, [0, 0, 100, 25]);
        assert_eq!(r.edge, Some((25.0, false, [0, 100])));
        let r = wipe(0.5, Dir::Down);
        assert_eq!(r.rect, [0, 25, 100, 50]);
        assert_eq!(r.edge, Some((25.0, false, [0, 100])));
        // 始まりと出きったときは走査線なし
        assert!(wipe(0.0, Dir::Left).edge.is_none());
        assert!(wipe(1.0, Dir::Left).edge.is_none());
        assert_eq!(wipe(1.0, Dir::Left).rect, [0, 0, 100, 50]);
    }

    #[test]
    fn crop_region_feather_only_on_cropped_edges() {
        let mut c = clip();
        c.crop_l = 10.0;
        c.feather = 2.0;
        let full = [0, 0, i64::MAX, i64::MAX];
        let s = crop_region(&c, &ts0(), 0.0, 0.0, 100.0, 50.0, full, 1.0).soft.unwrap();
        assert_eq!(s.rect[0], 10.0);
        assert!(s.rect[1] == f64::NEG_INFINITY && s.rect[2] == f64::INFINITY && s.rect[3] == f64::INFINITY);
        assert_eq!(s.px, 2.0);
        c.feather = 0.1;
        assert_eq!(crop_region(&c, &ts0(), 0.0, 0.0, 100.0, 50.0, full, 1.0).soft.unwrap().px, 0.5);
        c.feather = 0.0;
        assert!(crop_region(&c, &ts0(), 0.0, 0.0, 100.0, 50.0, full, 1.0).soft.is_none());
    }

    #[test]
    fn video_src_time_loop_and_speed() {
        let mut c = clip();
        // ループなし
        assert!((video_src_time(&c, 12.0, 4.0, 30.0) - 2.0).abs() < 1e-9);
        // ループで折り返す（dur - 1/fps で）
        c.looped = true;
        c.speed = 1.0;
        let st = 5.0_f64.rem_euclid(4.0 - 1.0 / 30.0);
        assert!((video_src_time(&c, 15.0, 4.0, 30.0) - st).abs() < 1e-9);
        // dur 0 は折り返さない
        assert!((video_src_time(&c, 15.0, 0.0, 30.0) - 5.0).abs() < 1e-9);
        // 速度つき
        c.looped = false;
        c.speed = 2.0;
        assert!((video_src_time(&c, 12.0, 4.0, 30.0) - 4.0).abs() < 1e-9);
    }

    #[test]
    fn even_fit_rounds_to_even_and_keeps_center() {
        let (wi, hi, x, y) = even_fit(0.0, 0.0, 101.0, 51.0);
        assert_eq!((wi, hi), (100, 50));
        // 1 画素ぶん小さくなったので、中心が合うように半分ずらす（0.5 → 四捨五入で 1）
        assert_eq!((x, y), (1, 1));
        let (wi, hi, _, _) = even_fit(0.0, 0.0, 0.2, 0.2);
        assert_eq!((wi, hi), (2, 2));
        let (wi, hi, x, y) = even_fit(10.0, 20.0, 100.0, 50.0);
        assert_eq!((wi, hi, x, y), (100, 50, 10, 20));
    }

    #[test]
    fn prefetch_frames_clamps_and_rounds() {
        assert_eq!(prefetch_frames(-3.0, 2.0, 30.0, 100.0), (0, 60));
        assert_eq!(prefetch_frames(1.0, 500.0, 30.0, 10.0), (30, 300));
        // 端数: 頭は floor、終わりは ceil
        assert_eq!(prefetch_frames(1.04, 2.04, 30.0, 100.0), (31, 62));
    }

    #[test]
    fn frame_size_cases() {
        assert_eq!(frame_size(1.0), (1920, 1080));
        assert_eq!(frame_size(2.0 / 3.0), (1280, 720));
        assert_eq!(frame_size(0.0), (2, 2));
    }

    #[test]
    fn nest_visible_cases() {
        let map = (1.0, 1.0, 100.0, 50.0);
        // 窓の中にキャンバスが収まる
        assert_eq!(nest_visible([0.0, 0.0, 1000.0, 1000.0], map, 200.0, 100.0, 1.0), Some([100, 50, 300, 150]));
        // はみ出すと窓で切る
        assert_eq!(nest_visible([150.0, 80.0, 250.0, 120.0], map, 200.0, 100.0, 1.0), Some([150, 80, 250, 120]));
        // 重ならない
        assert_eq!(nest_visible([400.0, 0.0, 500.0, 100.0], map, 200.0, 100.0, 1.0), None);
        // scale が掛かる
        assert_eq!(nest_visible([0.0, 0.0, 1000.0, 1000.0], map, 200.0, 100.0, 0.5), Some([50, 25, 150, 75]));
    }

    // ---- 編集点の切り替え ----

    #[test]
    fn crop_region_wipe_in_shared_frame() {
        let c = clip();
        let full = [0, 0, i64::MAX, i64::MAX];
        // A は左半分（0..100）、B は右にずれた別の箱（60..160）。合わせた箱は 0..160
        let frame = Some([0.0, 0.0, 160.0, 50.0]);
        let ts = |keep: Keep, k: f64| TransState { wipe: Some(Wipe { k, dir: Dir::Left, keep, frame }), ..ts0() };
        // 境目は U の 0 + 160 * 0.5 = 80。B（Near）は 60..80、A（Far）は 80..100
        let b = crop_region(&c, &ts(Keep::Near, 0.5), 60.0, 0.0, 100.0, 50.0, full, 1.0);
        assert_eq!(b.rect, [60, 0, 80, 50]);
        assert_eq!(b.edge, Some((80.0, true, [0, 50])));
        let a = crop_region(&c, &ts(Keep::Far, 0.5), 0.0, 0.0, 100.0, 50.0, full, 1.0);
        assert_eq!(a.rect, [80, 0, 100, 50]);
        // 走査線は B の側だけ
        assert!(a.edge.is_none());
        // k=0 は A だけ、k=1 は B だけ
        let b0 = crop_region(&c, &ts(Keep::Near, 0.0), 60.0, 0.0, 100.0, 50.0, full, 1.0).rect;
        assert!(b0[2] <= b0[0]);
        assert_eq!(crop_region(&c, &ts(Keep::Far, 0.0), 0.0, 0.0, 100.0, 50.0, full, 1.0).rect, [0, 0, 100, 50]);
        let b1 = crop_region(&c, &ts(Keep::Near, 1.0), 60.0, 0.0, 100.0, 50.0, full, 1.0);
        assert_eq!(b1.rect, [60, 0, 160, 50]);
        assert!(b1.edge.is_none());
        let a1 = crop_region(&c, &ts(Keep::Far, 1.0), 0.0, 0.0, 100.0, 50.0, full, 1.0);
        assert!(a1.rect[0] >= a1.rect[2]);
    }

    #[test]
    fn crop_region_wipe_boundary_same_for_a_and_b_in_every_dir() {
        let c = clip();
        let full = [0, 0, i64::MAX, i64::MAX];
        let frame = Some([10.0, 20.0, 210.0, 120.0]);
        for d in [Dir::Left, Dir::Right, Dir::Up, Dir::Down] {
            let mk = |keep| TransState { wipe: Some(Wipe { k: 0.3, dir: d, keep, frame }), ..ts0() };
            // 同じ大きさの A・B（どちらも U と同じ箱）なら、B と A がぴったり補い合う
            let b = crop_region(&c, &mk(Keep::Near), 10.0, 20.0, 200.0, 100.0, full, 1.0).rect;
            let a = crop_region(&c, &mk(Keep::Far), 10.0, 20.0, 200.0, 100.0, full, 1.0).rect;
            let (area_b, area_a) = ((b[2] - b[0]) * (b[3] - b[1]), (a[2] - a[0]) * (a[3] - a[1]));
            assert_eq!(area_a + area_b, 200 * 100, "{d:?}");
        }
    }

    #[test]
    fn clip_box_matches_place_and_crop() {
        let mut c = clip();
        c.x = 400.0;
        c.y = 300.0;
        c.scale = 0.5;
        c.crop_l = 10.0;
        c.crop_b = 25.0;
        let ts = TransState { dx: 5.0, scale: 1.2, ..ts0() };
        let (x, y, w, h) = place(&c, &ts, 0.5, (0.0, 0.0), (1.0, 1.0), 800.0, 400.0);
        let b = clip_box(&c, &ts, 0.5, (0.0, 0.0), (1.0, 1.0), 800.0, 400.0);
        assert_eq!(b, [x + w * 0.1, y, x + w, y + h * 0.75]);
        // crop_region の範囲と同じ箱（rect は整数に丸められる）
        let r = crop_region(&c, &ts, x, y, w, h, [0, 0, i64::MAX, i64::MAX], 0.5).rect;
        assert_eq!(r, [b[0].round() as i64, b[1].round() as i64, b[2].round() as i64, b[3].round() as i64]);
        assert_eq!(union_box([0.0, 5.0, 10.0, 20.0], [-2.0, 6.0, 8.0, 30.0]), [-2.0, 5.0, 10.0, 30.0]);
    }

    #[test]
    fn video_src_time_holds_at_ends_outside_clip() {
        let mut c = clip(); // start 10, dur 5
        c.src_in = 1.0;
        // 区間の外（頭より前）は素材の頭（0 秒）で止まる
        assert_eq!(video_src_time(&c, 5.0, 4.0, 30.0), 0.0);
        assert!((video_src_time(&c, 9.5, 4.0, 30.0) - 0.5).abs() < 1e-9);
        // 終わりより後は最後のコマで止まる
        assert!((video_src_time(&c, 40.0, 4.0, 30.0) - (4.0 - 1.0 / 30.0)).abs() < 1e-9);
        // 区間の中は今までと同じ（素材より長くても clamp しない）
        assert!((video_src_time(&c, 14.9, 4.0, 30.0) - 5.9).abs() < 1e-9);
        // ループは折り返す
        c.looped = true;
        assert!(video_src_time(&c, 9.0, 4.0, 30.0) >= 0.0);
    }

    fn mc(id: &str, start: f64, dur: f64) -> MediaClip {
        MediaClip { id: id.into(), src: format!("{id}.png"), start, dur, scale: 1.0, ..Default::default() }
    }

    fn et(kind: &str, align: &str, dur: f64) -> EditTrans {
        EditTrans { a: "a".into(), b: "b".into(), kind: kind.into(), dur, dir: "left".into(), align: align.into() }
    }

    #[test]
    fn track_draws_without_transitions_is_as_before() {
        let clips = vec![mc("a", 0.0, 5.0), mc("b", 3.0, 5.0), mc("c", 20.0, 1.0)];
        for t in [0.0, 2.9, 3.0, 4.99, 5.0, 7.5, 8.0, 20.5] {
            let got = track_draws(&clips, &[], t, 30.0);
            let want: Vec<Draw> = clips.iter().enumerate().filter(|(_, c)| clip_live(c, t))
                .map(|(i, c)| Draw { clip: i, ts: trans::state(c, t), mate: None }).collect();
            assert_eq!(got, want, "t={t}");
        }
        // 外れた切り替え（接していない・クリップが無い）も無いのと同じ
        let far = vec![mc("a", 0.0, 5.0), mc("b", 9.0, 5.0)];
        let stale = [et("fade", "center", 1.0), EditTrans { a: "x".into(), b: "y".into(), kind: "fade".into(), ..Default::default() }];
        for t in [4.9, 5.0, 9.2] {
            assert_eq!(track_draws(&far, &stale, t, 30.0), track_draws(&far, &[], t, 30.0));
        }
    }

    #[test]
    fn track_draws_a_then_b_inside_window_even_if_b_listed_first() {
        // トラックの中の順番が B, A でも、区間の中は A を先・B を後
        let clips = vec![mc("b", 5.0, 5.0), mc("a", 0.0, 5.0)];
        let e = et("fade", "center", 1.0);
        let d = track_draws(&clips, &[e.clone()], 4.8, 30.0);
        // 区間の中: B がまだ始まっていなくても描く（はみ出し分）
        assert_eq!(d.iter().map(|x| clips[x.clip].id.as_str()).collect::<Vec<_>>(), ["a", "b"]);
        let d = track_draws(&clips, &[e.clone()], 5.2, 30.0);
        // A は終わっているが、区間の中なので描く
        assert_eq!(d.iter().map(|x| clips[x.clip].id.as_str()).collect::<Vec<_>>(), ["a", "b"]);
        // 区間の外
        let d = track_draws(&clips, &[e.clone()], 3.0, 30.0);
        assert_eq!(d.len(), 1);
        assert_eq!(clips[d[0].clip].id, "a");
        let d = track_draws(&clips, &[e], 7.0, 30.0);
        assert_eq!(d.len(), 1);
        assert_eq!(clips[d[0].clip].id, "b");
    }

    #[test]
    fn track_draws_skips_own_out_and_in_while_transition_exists() {
        let mut a = mc("a", 0.0, 5.0);
        let mut b = mc("b", 5.0, 5.0);
        a.trans_out = Trans { kind: "fade".into(), dur: 1.0, dir: String::new() };
        b.trans_in = Trans { kind: "fade".into(), dur: 1.0, dir: String::new() };
        let clips = vec![a, b];
        // 区間の外でも、切り替えがあるあいだは A の抜け・B の入りを使わない（A は終わりぎわまで全部見える）
        let d = track_draws(&clips, &[et("fade", "start", 0.5)], 4.9, 30.0);
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].ts.alpha, 1.0);
        // 切り替えが無ければ A の抜けが効く
        assert!(track_draws(&clips, &[], 4.9, 30.0)[0].ts.alpha < 1.0);
    }

    #[test]
    fn track_draws_wipe_has_mates() {
        let clips = vec![mc("a", 0.0, 5.0), mc("b", 5.0, 5.0)];
        let d = track_draws(&clips, &[et("wipe", "center", 1.0)], 5.0, 30.0);
        assert_eq!(d.len(), 2);
        assert_eq!((d[0].clip, d[0].mate), (0, Some(1)));
        assert_eq!((d[1].clip, d[1].mate), (1, Some(0)));
        assert_eq!(d[0].ts.wipe.unwrap().keep, Keep::Far);
        assert_eq!(d[1].ts.wipe.unwrap().keep, Keep::Near);
        // フェードに相手は要らない
        let d = track_draws(&clips, &[et("fade", "center", 1.0)], 5.0, 30.0);
        assert!(d.iter().all(|x| x.mate.is_none()));
    }

    #[test]
    fn track_draws_chain_a_b_c() {
        // A→B→C で B は両方の切り替えに入る。B の入り・抜けはどちらも使わない
        let clips = vec![mc("a", 0.0, 5.0), mc("b", 5.0, 5.0), mc("c", 10.0, 5.0)];
        let t1 = et("fade", "center", 1.0);
        let t2 = EditTrans { a: "b".into(), b: "c".into(), kind: "fade".into(), dur: 1.0, ..Default::default() };
        let ts = [t1, t2];
        let ids = |t: f64| track_draws(&clips, &ts, t, 30.0).iter().map(|x| clips[x.clip].id.clone()).collect::<Vec<_>>();
        assert_eq!(ids(2.0), ["a"]);
        assert_eq!(ids(5.0), ["a", "b"]);
        assert_eq!(ids(7.0), ["b"]);
        assert_eq!(ids(10.0), ["b", "c"]);
        assert_eq!(ids(12.0), ["c"]);
    }
}
