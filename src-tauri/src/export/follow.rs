//! `export talk` の録画の追従: cue の時刻の表（files/script_cues.json）が変わったぶんだけ、
//! RecWindow に差し込んだ録画（project.json の `nests` の素材。`start` は出力の絶対秒）を動かす。
//!
//! ファイルに触らない純粋な関数だけを置く（読み書きは talk.rs）。

use crate::project::Nest;
use crate::script::rekey::{self, CueMap};
use ak_proto::CueTable;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};

/// これより小さい差は動かさない（表の時刻は ms の丸め）
const EPS: f64 = 0.0005;

/// 動かした素材 1 本（書き出しの返りの `media_shift.clips`）
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Moved {
    /// 付け替え後のキー
    pub key: String,
    pub clip_id: String,
    /// 基準にした cue の新しい番号
    pub cue: usize,
    pub from: f64,
    pub to: f64,
}

/// 動かす 1 本の場所（付け替え前のキー・トラック・素材の順番）
#[derive(Debug)]
pub struct Move {
    old_key: String,
    track: usize,
    clip: usize,
    pub info: Moved,
}

/// 動かす予定と、知らせること
#[derive(Debug, Default)]
pub struct Shift {
    pub moves: Vec<Move>,
    /// 対応する cue が無くて動かせない素材
    pub unmapped: Vec<String>,
    /// 0 秒より前になるので 0 秒で止める素材
    pub clamped: Vec<String>,
    /// 違う秒数だけ動くことになる、切り替えでつながった 2 つ
    pub split: Vec<String>,
}

/// 古い表の cue → 新しい表の cue の対応（キーの付け替えと同じ突き合わせ。`[speaker] text` の並びで引く）
pub fn table_map(old: &CueTable, new: &CueTable) -> CueMap {
    let lines = |t: &CueTable| t.cues.iter().map(|c| format!("[{}] {}", c.speaker, c.text)).collect::<Vec<_>>();
    rekey::cue_map(&lines(old), &lines(new))
}

fn r3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

/// どの素材をどれだけ動かすかを決める。`nests` のキーは付け替え前のもの。`keys` はキーの付け替えの予定
/// （返すキーは付け替え後。付け替えで削除するキーの録画は数えない）。
///
/// 素材の始まりが入っている古い cue（窓のキーの cue より前にはしない）の開始が、新しい表でずれたぶんだけ動かす。
/// その cue に対応が無ければ窓のキーの cue を使う
pub fn plan(old: &CueTable, new: &CueTable, map: &CueMap, nests: &BTreeMap<String, Nest>, keys: &rekey::Plan) -> Shift {
    let mut out = Shift::default();
    if old == new {
        return out;
    }
    let renamed: HashMap<&str, &str> = keys.renamed.iter().map(|(o, n)| (o.as_str(), n.as_str())).collect();
    for (old_key, nest) in nests {
        if keys.dropped.contains(old_key) {
            continue;
        }
        let key = renamed.get(old_key.as_str()).copied().unwrap_or(old_key);
        // 窓のキーの cue（読めない・前の表に無い番号なら、使わない）
        let window = rekey::parse_key(old_key).map(|(_, c, _)| c).filter(|c| (1..=old.cues.len()).contains(c));
        // 切り替えの食い違いを調べるための、素材ごとの動く秒数
        let mut delta_of: HashMap<&str, f64> = HashMap::new();
        for (ti, track) in nest.tracks.iter().enumerate() {
            for (ci, clip) in track.clips.iter().enumerate() {
                let at = old.cues.iter().rposition(|c| c.start <= clip.start + 0.001).map(|i| i + 1);
                let g = at.max(window);
                let pair = |c: Option<usize>| c.and_then(|c| map.get(&c).and_then(|&n| new.cues.get(n.wrapping_sub(1)).map(|x| (c, n, x.start))));
                let label = || format!("{key} の {}", if clip.name.is_empty() { &clip.id } else { &clip.name });
                let Some((c, n, new_start)) = pair(g).or_else(|| pair(window)) else {
                    out.unmapped.push(label());
                    continue;
                };
                let delta = new_start - old.cues[c - 1].start;
                if delta.abs() < EPS {
                    continue;
                }
                let mut to = r3(clip.start + delta);
                let mut actual = delta;
                if to < 0.0 {
                    out.clamped.push(label());
                    to = 0.0;
                    actual = -clip.start;
                }
                delta_of.insert(&clip.id, actual);
                if (to - clip.start).abs() < EPS {
                    continue;
                }
                out.moves.push(Move {
                    old_key: old_key.clone(),
                    track: ti,
                    clip: ci,
                    info: Moved { key: key.to_string(), clip_id: clip.id.clone(), cue: n, from: clip.start, to },
                });
            }
        }
        for track in &nest.tracks {
            for t in &track.transitions {
                let find = |id: &str| track.clips.iter().find(|c| c.id == id);
                let (Some(a), Some(b)) = (find(&t.a), find(&t.b)) else { continue };
                let d = |id: &str| delta_of.get(id).copied().unwrap_or(0.0);
                if (d(&a.id) - d(&b.id)).abs() >= EPS {
                    out.split.push(format!("{key} の {} → {}", a.name, b.name));
                }
            }
        }
    }
    out
}

/// 予定どおりに `start` を書き換える（長さ・src_in などは変えない）。キーを付け替える前に呼ぶ
pub fn apply(nests: &mut BTreeMap<String, Nest>, shift: &Shift) {
    for m in &shift.moves {
        if let Some(c) = nests.get_mut(&m.old_key).and_then(|n| n.tracks.get_mut(m.track)).and_then(|t| t.clips.get_mut(m.clip)) {
            c.start = m.info.to;
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::project::{EditTrans, MediaClip, Track};
    use ak_proto::Cue;

    /// (文, 開始) の並びから表を作る
    pub fn table(cues: &[(&str, f64)]) -> CueTable {
        CueTable {
            cues: cues
                .iter()
                .enumerate()
                .map(|(i, (t, s))| Cue { n: i as i64 + 1, start: *s, end: s + 1.0, text: t.to_string(), speaker: "A".into() })
                .collect(),
        }
    }

    /// (id, 開始) の素材を 1 トラックに並べた窓
    pub fn nest(clips: &[(&str, f64)]) -> Nest {
        let clips = clips
            .iter()
            .map(|(id, s)| MediaClip { id: id.to_string(), name: id.to_string(), src: "a.mp4".into(), start: *s, dur: 2.0, src_in: 1.5, ..Default::default() })
            .collect();
        Nest { tracks: vec![Track { clips, ..Default::default() }], ..Default::default() }
    }

    fn nests(xs: &[(&str, Nest)]) -> BTreeMap<String, Nest> {
        xs.iter().map(|(k, n)| (k.to_string(), n.clone())).collect()
    }

    fn run(old: &CueTable, new: &CueTable, n: &BTreeMap<String, Nest>) -> Shift {
        plan(old, new, &table_map(old, new), n, &rekey::Plan::default())
    }

    fn got(s: &Shift) -> Vec<(&str, usize, f64, f64)> {
        s.moves.iter().map(|m| (m.info.clip_id.as_str(), m.info.cue, m.info.from, m.info.to)).collect()
    }

    const OLD: &[(&str, f64)] = &[("一", 0.0), ("二", 2.0), ("三", 4.0)];

    #[test]
    fn added_gap_moves_clips_from_that_cue() {
        let n = nests(&[("RecWindow@c1#1", nest(&[("a", 0.5)])), ("RecWindow@c2#1", nest(&[("b", 2.25)]))]);
        let s = run(&table(OLD), &table(&[("一", 0.0), ("二", 3.2), ("三", 5.2)]), &n);
        assert_eq!(got(&s), vec![("b", 2, 2.25, 3.45)]);
        assert!(s.unmapped.is_empty() && s.clamped.is_empty() && s.split.is_empty());
        let mut m = n.clone();
        apply(&mut m, &s);
        let c = &m["RecWindow@c2#1"].tracks[0].clips[0];
        assert_eq!((c.start, c.dur, c.src_in), (3.45, 2.0, 1.5));
    }

    #[test]
    fn shorter_voice_moves_clips_earlier_and_stops_at_zero() {
        let n = nests(&[("RecWindow@c2#1", nest(&[("a", 2.0), ("b", 4.5)]))]);
        let s = run(&table(OLD), &table(&[("一", 0.0), ("二", 1.4), ("三", 3.1)]), &n);
        assert_eq!(got(&s), vec![("a", 2, 2.0, 1.4), ("b", 3, 4.5, 3.6)]);
        // 窓の cue のずれより手前にある素材は、0 秒で止める
        let n = nests(&[("RecWindow@c2#1", nest(&[("c", 0.2)]))]);
        let s = run(&table(OLD), &table(&[("一", 0.0), ("二", 1.0), ("三", 3.0)]), &n);
        assert_eq!(got(&s), vec![("c", 2, 0.2, 0.0)]);
        assert_eq!(s.clamped, vec!["RecWindow@c2#1 の c"]);
    }

    #[test]
    fn inserted_and_deleted_lines_follow_the_map() {
        let n = nests(&[("RecWindow@c2#1", nest(&[("a", 2.5)])), ("RecWindow@c3#1", nest(&[("b", 4.0)]))]);
        let added = table(&[("一", 0.0), ("足した行", 2.0), ("二", 3.5), ("三", 5.5)]);
        assert_eq!(got(&run(&table(OLD), &added, &n)), vec![("a", 3, 2.5, 4.0), ("b", 4, 4.0, 5.5)]);
        // 二を消した: a は入っている cue も窓の cue も無くなったので動かさず知らせる
        let s = run(&table(OLD), &table(&[("一", 0.0), ("三", 2.0)]), &n);
        assert_eq!(got(&s), vec![("b", 2, 4.0, 2.0)]);
        assert_eq!(s.unmapped, vec!["RecWindow@c2#1 の a"]);
    }

    /// 素材の始まりが入っている cue に対応が無ければ、窓のキーの cue のずれを使う
    #[test]
    fn falls_back_to_the_window_cue() {
        let n = nests(&[("RecWindow@c1#1", nest(&[("a", 2.5)]))]);
        let s = run(&table(OLD), &table(&[("一", 1.0), ("三", 3.0)]), &n);
        assert_eq!(got(&s), vec![("a", 1, 2.5, 3.5)]);
    }

    #[test]
    fn same_table_moves_nothing() {
        let n = nests(&[("RecWindow@c1#1", nest(&[("a", 0.5)])), ("gui:x", nest(&[("b", 9.0)]))]);
        let s = run(&table(OLD), &table(OLD), &n);
        assert!(s.moves.is_empty() && s.unmapped.is_empty());
        // ms の丸めより小さい差は動かさない
        let s = run(&table(OLD), &table(&[("一", 0.0004), ("二", 2.0004), ("三", 4.0)]), &n);
        assert!(s.moves.is_empty());
    }

    #[test]
    fn clips_of_one_window_follow_their_own_cues() {
        let n = nests(&[("RecWindow@c1#1", nest(&[("a", 0.0), ("b", 1.999), ("c", 4.1)]))]);
        let s = run(&table(OLD), &table(&[("一", 0.0), ("二", 2.5), ("三", 6.0)]), &n);
        // 1.999 は cue 2 の開始と 1ms 以内なので cue 2
        assert_eq!(got(&s), vec![("b", 2, 1.999, 2.499), ("c", 3, 4.1, 6.1)]);
    }

    /// 窓の cue より前に始まる素材は、窓の cue のずれで動かす
    #[test]
    fn clip_starting_before_the_window_cue() {
        let new = table(&[("一", 0.0), ("二", 2.0), ("三", 7.0)]);
        let n = nests(&[("RecWindow@c3#1", nest(&[("a", 3.5)]))]);
        assert_eq!(got(&run(&table(OLD), &new, &n)), vec![("a", 3, 3.5, 6.5)]);
        // キーが読めない窓は、始まりの cue だけで決める
        let n = nests(&[("gui:x", nest(&[("a", 3.5)]))]);
        assert!(run(&table(OLD), &new, &n).moves.is_empty());
        let n = nests(&[("gui:x", nest(&[("a", 0.5)]))]);
        let s = run(&table(&[("一", 1.0)]), &table(&[("一", 2.0)]), &n);
        assert!(s.moves.is_empty());
        assert_eq!(s.unmapped, vec!["gui:x の a"]);
    }

    #[test]
    fn warns_when_a_transition_is_split() {
        let mut w = nest(&[("a", 0.0), ("b", 2.0)]);
        w.tracks[0].transitions.push(EditTrans { a: "a".into(), b: "b".into(), kind: "wipe".into(), ..Default::default() });
        let n = nests(&[("RecWindow@c1#1", w)]);
        let s = run(&table(OLD), &table(&[("一", 0.0), ("二", 3.0), ("三", 5.0)]), &n);
        assert_eq!(s.split, vec!["RecWindow@c1#1 の a → b"]);
        assert_eq!(s.moves.len(), 1);
        // そろって動くなら知らせない
        let s = run(&table(OLD), &table(&[("一", 1.0), ("二", 3.0), ("三", 5.0)]), &n);
        assert!(s.split.is_empty());
        assert_eq!(s.moves.len(), 2);
    }

    /// キーの付け替えと同時: 返すキーは付け替え後、計算は付け替え前のキー。削除するキーの録画は数えない
    #[test]
    fn keys_are_reported_after_renaming() {
        let new = table(&[("足した行", 0.0), ("一", 2.0), ("二", 4.0), ("三", 6.0)]);
        let old = table(OLD);
        let map = table_map(&old, &new);
        let n = nests(&[("RecWindow@c1#1", nest(&[("a", 0.5)]))]);
        let keys = rekey::plan(n.keys(), &map, 3);
        let s = plan(&old, &new, &map, &n, &keys);
        assert_eq!(s.moves[0].info, Moved { key: "RecWindow@c2#1".into(), clip_id: "a".into(), cue: 2, from: 0.5, to: 2.5 });
        let dropped = rekey::Plan { dropped: vec!["RecWindow@c1#1".into()], ..Default::default() };
        assert!(plan(&old, &new, &map, &n, &dropped).moves.is_empty());
    }
}
