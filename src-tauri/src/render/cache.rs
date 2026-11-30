//! 演出のコマのキャッシュ。鍵は「そのコマに出ているクリップの指紋＋微調整」なので、
//! 1 つのクリップを直しても、そのクリップが出ていないコマのキャッシュはそのまま使える。

use crate::render::engine::{Desc, OverlayFrame};
use parking_lot::Mutex;
use serde_json::Value;
use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::sync::Arc;

/// LZ4 で縮めた RGBA 1 枚（rect の中だけ）
pub struct Packed {
    lz: Vec<u8>,
    raw_len: usize,
}

impl Packed {
    fn new(rgba: &[u8]) -> Self {
        Packed { lz: lz4_flex::compress(rgba), raw_len: rgba.len() }
    }

    pub fn rgba(&self) -> Vec<u8> {
        lz4_flex::decompress(&self.lz, self.raw_len).unwrap_or_default()
    }
}

/// 演出のコマの層 1 枚（RecWindow のクリップのキーつき）
pub struct CachedLayer {
    pub key: String,
    pub rect: Option<[u32; 4]>,
    pub packed: Packed,
}

pub struct CachedOverlay {
    pub w: u32,
    pub h: u32,
    pub rect: Option<[u32; 4]>,
    packed: Packed,
    /// RecWindow ごとの上の層（下から順。無ければ空）
    pub layers: Vec<CachedLayer>,
}

impl CachedOverlay {
    pub fn from_frame(f: &OverlayFrame) -> Self {
        CachedOverlay {
            w: f.w,
            h: f.h,
            rect: f.rect,
            packed: Packed::new(&f.rgba),
            layers: f.layers.iter().map(|l| CachedLayer { key: l.key.clone(), rect: l.rect, packed: Packed::new(&l.rgba) }).collect(),
        }
    }

    /// いちばん下の層の RGBA
    pub fn rgba(&self) -> Vec<u8> {
        self.packed.rgba()
    }

    /// 層に出てくる RecWindow のクリップのキー（下から順）
    pub fn layer_keys(&self) -> Vec<&str> {
        self.layers.iter().map(|l| l.key.as_str()).collect()
    }

    /// 全部の層の合計の大きさの目安
    pub fn bytes(&self) -> usize {
        self.packed.lz.len() + self.layers.iter().map(|l| l.packed.lz.len()).sum::<usize>() + 64
    }
}

pub struct OverlayCache {
    map: Mutex<HashMap<u64, (Arc<CachedOverlay>, u64)>>,
    tick: Mutex<u64>,
    bytes: Mutex<usize>,
    pub budget: Mutex<usize>,
    /// 描くのに失敗したコマの鍵（待ち続けないために覚える。鍵は中身の指紋なので、直せば別の鍵になる）
    failed: Mutex<HashSet<u64>>,
}

/// 覚えておく失敗の数の上限（超えたら空にする）
const FAILED_MAX: usize = 10000;

impl OverlayCache {
    pub fn new(budget_mb: usize) -> Self {
        OverlayCache {
            map: Mutex::new(HashMap::new()),
            tick: Mutex::new(0),
            bytes: Mutex::new(0),
            budget: Mutex::new(budget_mb << 20),
            failed: Mutex::new(HashSet::new()),
        }
    }

    /// このコマは描くのに失敗した、と覚える。
    pub fn mark_failed(&self, k: u64) {
        let mut f = self.failed.lock();
        if f.len() >= FAILED_MAX {
            f.clear();
        }
        f.insert(k);
    }

    pub fn is_failed(&self, k: u64) -> bool {
        self.failed.lock().contains(&k)
    }

    pub fn get(&self, k: u64) -> Option<Arc<CachedOverlay>> {
        let mut t = self.tick.lock();
        *t += 1;
        let mut m = self.map.lock();
        if let Some(e) = m.get_mut(&k) {
            e.1 = *t;
            return Some(e.0.clone());
        }
        None
    }

    pub fn contains(&self, k: u64) -> bool {
        self.map.lock().contains_key(&k)
    }

    pub fn put(&self, k: u64, v: Arc<CachedOverlay>) {
        let t = {
            let mut t = self.tick.lock();
            *t += 1;
            *t
        };
        let mut m = self.map.lock();
        let mut b = self.bytes.lock();
        *b += v.bytes();
        if let Some(old) = m.insert(k, (v, t)) {
            *b -= old.0.bytes();
        }
        let budget = *self.budget.lock();
        if *b > budget {
            // 古い方から 2 割捨てる
            let mut ticks: Vec<(u64, u64)> = m.iter().map(|(k, (_, t))| (*t, *k)).collect();
            ticks.sort_unstable();
            let target = budget * 8 / 10;
            for (_, k) in ticks {
                if *b <= target {
                    break;
                }
                if let Some(old) = m.remove(&k) {
                    *b -= old.0.bytes();
                }
            }
        }
    }

    pub fn clear(&self) {
        self.map.lock().clear();
        self.failed.lock().clear();
        *self.bytes.lock() = 0;
    }

    pub fn stats(&self) -> (usize, usize) {
        (self.map.lock().len(), *self.bytes.lock())
    }
}

pub fn ov_num(o: Option<&Value>, k: &str) -> f64 {
    o.and_then(|o| o.get(k)).and_then(|v| v.as_f64()).unwrap_or(0.0)
}

/// クリップの、微調整を入れた後の見えている区間。画面の groupSpan と見本 ui_rules.json で縛っている（app/rules_fixture.rs）。
pub fn group_span(g: &crate::render::engine::Group, ov: &Value) -> (f64, f64, bool) {
    let o = ov.get(&g.key);
    let hidden = o.and_then(|o| o.get("hidden")).and_then(|v| v.as_bool()).unwrap_or(false);
    let sh = ov_num(o, "shift");
    let en = ov_num(o, "end");
    (g.t0 + sh, (g.t1 + sh + en).max(g.t0 + sh + 0.05), hidden)
}

/// 時刻 t に、隠していないクリップが 1 つでもかかっているか（区間は始まりを含み、終わりを含まない）。
pub fn any_group_at(groups: &[crate::render::engine::Group], ov: &Value, t: f64) -> bool {
    groups.iter().any(|g| {
        let (a, b, hid) = group_span(g, ov);
        !hid && t >= a && t < b
    })
}

/// 微調整の `no_placeholder` が時刻 t で仮表示を消すか（`akfx_worker.py` の `_no_placeholder` と同じ規則）。
/// `true`・`false`・`null`、または全要素が数値 2 要素配列 `[a, b]` のときは `Some(bool)` を返す。
/// 数値文字列など想定外の形（Python 側と解釈がずれうる形）は `None` を返し、安全側に倒して値を丸ごとハッシュする。
pub fn no_placeholder_at(v: &Value, t: f64) -> Option<bool> {
    match v {
        Value::Bool(b) => Some(*b),
        Value::Null => Some(false),
        Value::Array(arr) => {
            let mut hit = false;
            for item in arr {
                let Some(pair) = item.as_array() else { return None };
                if pair.len() != 2 {
                    return None;
                }
                let (Some(a), Some(b)) = (pair[0].as_f64(), pair[1].as_f64()) else {
                    return None;
                };
                if a <= t && t < b {
                    hit = true;
                }
            }
            Some(hit)
        }
        _ => None,
    }
}

/// コマの鍵。そのコマに出ているクリップのキー・指紋・微調整だけから作る。
/// キーも入れるのは、コマが RecWindow の層をクリップのキーで持つから（キーが付け替わると、ネストを挟む位置が変わる）。
/// `no_placeholder` は時刻 t での真偽値に畳み込む（ネストの再生倍率や長さを変えても、覆われ方が同じコマのキャッシュを残す）
pub fn frame_key(desc: &Desc, ov: &Value, f: i64, scale: f64, placeholder: bool) -> u64 {
    let t = f as f64 / desc.fps;
    let mut h = DefaultHasher::new();
    f.hash(&mut h);
    ((scale * 1000.0).round() as i64).hash(&mut h);
    placeholder.hash(&mut h);
    desc.path.hash(&mut h);
    for g in &desc.groups {
        let (a, b, hidden) = group_span(g, ov);
        if hidden || t < a || t >= b {
            continue;
        }
        g.key.hash(&mut h);
        g.fp.hash(&mut h);
        if let Some(o) = ov.get(&g.key) {
            if let Some(map) = o.as_object() {
                if let Some(np) = map.get("no_placeholder") {
                    if let Some(covered) = no_placeholder_at(np, t) {
                        let mut rest = map.clone();
                        rest.remove("no_placeholder");
                        if !rest.is_empty() {
                            Value::Object(rest).to_string().hash(&mut h);
                        }
                        if covered {
                            "no_placeholder:1".hash(&mut h);
                        }
                        continue;
                    }
                }
            }
            o.to_string().hash(&mut h);
        }
    }
    h.finish()
}

/// キャッシュに入っている区間（[t0, t1] の列）。タイムラインの上の「レンダリング済み」の帯に使う。
pub fn cached_ranges(cache: &OverlayCache, desc: &Desc, ov: &Value, scale: f64, placeholder: bool) -> Vec<[f64; 3]> {
    let n = (desc.end * desc.fps).ceil() as i64;
    let mut out: Vec<[f64; 3]> = vec![];
    // 区間ごとに「何も出ていない」コマは描かなくてよいので、空として扱う（緑）
    let mut cur: Option<(i64, i64, f64)> = None; // (開始, 終わり, 状態 1=済 0=空)
    for f in 0..n {
        let t = f as f64 / desc.fps;
        let any = any_group_at(&desc.groups, ov, t);
        let state = if !any {
            0.0
        } else if cache.contains(frame_key(desc, ov, f, scale, placeholder)) {
            1.0
        } else {
            -1.0
        };
        match cur {
            Some((s, _, st)) if st == state => cur = Some((s, f, st)),
            _ => {
                if let Some((s, e, st)) = cur {
                    out.push([s as f64 / desc.fps, (e + 1) as f64 / desc.fps, st]);
                }
                cur = Some((f, f, state));
            }
        }
    }
    if let Some((s, e, st)) = cur {
        out.push([s as f64 / desc.fps, (e + 1) as f64 / desc.fps, st]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn group(key: &str, t0: f64, t1: f64) -> crate::render::engine::Group {
        serde_json::from_value(json!({
            "key": key, "label": "", "line": 0, "src": "", "t0": t0, "t1": t1, "n": 1, "kinds": [],
            "z": 0.0, "fp": "", "gui": false, "se": [], "bbox": null
        }))
        .unwrap()
    }

    #[test]
    fn cached_overlay_keeps_layers() {
        use crate::render::engine::OverlayLayer;
        let fr = OverlayFrame {
            w: 100, h: 50, rect: Some([0, 0, 2, 1]), rgba: vec![1; 8],
            layers: vec![
                OverlayLayer { key: "RecWindow@c1#1".into(), rect: Some([10, 20, 3, 1]), rgba: vec![2; 12] },
                OverlayLayer { key: "RecWindow@c2#1".into(), rect: None, rgba: vec![] },
            ],
            ms: 0.0,
        };
        let c = CachedOverlay::from_frame(&fr);
        assert_eq!(c.rgba(), vec![1u8; 8]);
        assert_eq!(c.layer_keys(), vec!["RecWindow@c1#1", "RecWindow@c2#1"]);
        assert_eq!(c.layers[0].rect, Some([10, 20, 3, 1]));
        assert_eq!(c.layers[0].packed.rgba(), vec![2u8; 12]);
        assert_eq!(c.layers[1].rect, None);
        // 層のぶんも大きさに入る
        let plain = CachedOverlay::from_frame(&OverlayFrame { layers: vec![], ..fr.clone() });
        assert!(c.bytes() > plain.bytes());
        assert!(plain.layers.is_empty());
    }

    #[test]
    fn any_group_at_edges_hidden_and_shift() {
        let gs = vec![group("a", 1.0, 2.0)];
        let none = json!({});
        assert!(!any_group_at(&gs, &none, 0.99));
        assert!(any_group_at(&gs, &none, 1.0));
        assert!(any_group_at(&gs, &none, 1.99));
        assert!(!any_group_at(&gs, &none, 2.0));
        assert!(!any_group_at(&[], &none, 1.5));
        // 隠した群は出ない
        assert!(!any_group_at(&gs, &json!({"a": {"hidden": true}}), 1.5));
        // ずらした群は、ずらした後の区間で
        let shifted = json!({"a": {"shift": 5.0}});
        assert!(!any_group_at(&gs, &shifted, 1.5));
        assert!(any_group_at(&gs, &shifted, 6.0));
        assert!(!any_group_at(&gs, &shifted, 7.0));
        // 別の群が出ていればよい
        let two = vec![group("a", 1.0, 2.0), group("b", 3.0, 4.0)];
        assert!(any_group_at(&two, &json!({"a": {"hidden": true}}), 3.5));
    }

    #[test]
    fn frame_key_changes_when_clip_key_changes() {
        // 中身（指紋）も微調整も同じまま、台本の cue のずれなどでキーだけ付け替わったとき、
        // 前のキーの RecWindow の層を持ったコマを使い回さない（ネストを挟む位置がずれる）
        let desc = |key: &str| -> Desc {
            serde_json::from_value(json!({
                "path": "fx/a_fx.py", "end": 10.0, "fps": 60.0, "w": 1920, "h": 1080,
                "groups": [group(key, 5.0, 9.0)], "cues": [], "sync": [], "sync_used": [],
                "meta": {}, "build_sec": 0.0, "stage": [], "rec_box": []
            }))
            .unwrap()
        };
        let ov = json!({});
        let k = |key: &str| frame_key(&desc(key), &ov, 360, 1.0, true);
        assert_eq!(k("RecWindow@c6#1"), k("RecWindow@c6#1"));
        assert_ne!(k("RecWindow@c6#1"), k("RecWindow@c7#1"));
        assert_ne!(k("RecWindow@c6#1"), k("RecWindow@c6#2"));
    }

    #[test]
    fn no_placeholder_at_edges_and_fallback() {
        assert_eq!(no_placeholder_at(&json!(true), 5.0), Some(true));
        assert_eq!(no_placeholder_at(&json!(false), 5.0), Some(false));
        assert_eq!(no_placeholder_at(&json!(null), 5.0), Some(false));
        let spans = json!([[1.0, 2.5], [4.0, 6.0]]);
        assert_eq!(no_placeholder_at(&spans, 0.99), Some(false));
        assert_eq!(no_placeholder_at(&spans, 1.0), Some(true));
        assert_eq!(no_placeholder_at(&spans, 2.49), Some(true));
        assert_eq!(no_placeholder_at(&spans, 2.5), Some(false));
        assert_eq!(no_placeholder_at(&spans, 4.0), Some(true));
        assert_eq!(no_placeholder_at(&spans, 6.0), Some(false));
        // 想定外の形（数値文字列・要素数違い）は None で安全側に倒す
        assert_eq!(no_placeholder_at(&json!([["1.0", "2.0"]]), 1.5), None);
        assert_eq!(no_placeholder_at(&json!([[1.0]]), 1.5), None);
        assert_eq!(no_placeholder_at(&json!("yes"), 1.5), None);
    }

    #[test]
    fn frame_key_folds_no_placeholder_to_bool_at_t() {
        let d: Desc = serde_json::from_value(json!({
            "path": "fx/a_fx.py", "end": 20.0, "fps": 10.0, "w": 1920, "h": 1080,
            "groups": [group("RecWindow@c6#1", 5.0, 15.0)], "cues": [], "sync": [], "sync_used": [],
            "meta": {}, "build_sec": 0.0, "stage": [], "rec_box": []
        }))
        .unwrap();
        let a = json!({"RecWindow@c6#1": {"dx": 10, "no_placeholder": [[6.0, 10.0]]}});
        let b = json!({"RecWindow@c6#1": {"dx": 10, "no_placeholder": [[6.0, 12.0]]}});
        let dx2 = json!({"RecWindow@c6#1": {"dx": 20, "no_placeholder": [[6.0, 10.0]]}});
        // t=8.0（f=80）はどちらも覆われているので鍵が一致（キャッシュが消えない）
        assert_eq!(frame_key(&d, &a, 80, 0.5, true), frame_key(&d, &b, 80, 0.5, true));
        // t=5.5（f=55）はどちらも覆われていないので鍵が一致
        assert_eq!(frame_key(&d, &a, 55, 0.5, true), frame_key(&d, &b, 55, 0.5, true));
        // t=11.0（f=110）は a では覆われず b では覆われるので鍵が変わる
        assert_ne!(frame_key(&d, &a, 110, 0.5, true), frame_key(&d, &b, 110, 0.5, true));
        // 他の項目（dx）が変われば覆われていても鍵が変わる
        assert_ne!(frame_key(&d, &a, 80, 0.5, true), frame_key(&d, &dx2, 80, 0.5, true));
        // 想定外の形は畳まずそのままハッシュ（値が違えば鍵も変わる）
        let s1 = json!({"RecWindow@c6#1": {"no_placeholder": [["6.0", "10.0"]]}});
        let s2 = json!({"RecWindow@c6#1": {"no_placeholder": [["6.0", "12.0"]]}});
        assert_ne!(frame_key(&d, &s1, 80, 0.5, true), frame_key(&d, &s2, 80, 0.5, true));
    }
}
