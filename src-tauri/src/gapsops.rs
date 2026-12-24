//! 行の前の間（gap_before）と全体の間隔（gap / block_gap）を、外（Claude）から直す（`gaps_set`）。
//! 確かめて直す部分（`apply`）と返りを作る部分（`report`）は純粋な関数で、書くのは `set`。

use crate::app::error::{bad_input, no_project, not_found};
use crate::core::Core;
use crate::project::ProjectDoc;
use crate::script::format::{tts_key_text, Line};
use crate::script::Script;
use crate::voice::layout::{gap_actuals, VoiceItem};
use ak_proto::http::GapsSetReq;
use anyhow::Result;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::HashSet;

fn r3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

/// `apply` で直したもの
#[derive(Debug, Default)]
pub struct Applied {
    /// 指した行の id（items の順）
    pub lines: Vec<String>,
    /// 前の間が実際に変わった行の数
    pub changed: usize,
    /// 全体の gap・block_gap が変わった
    pub gaps_changed: bool,
}

/// 秒の指定（0 以上の有限の数）。小数 3 桁に丸める
fn seconds(v: &Value) -> Option<f64> {
    v.as_f64().filter(|x| *x >= 0.0).map(r3).filter(|x| x.is_finite())
}

fn line_mut<'a>(s: &'a mut Script, id: &str) -> Option<&'a mut Line> {
    s.blocks.iter_mut().flat_map(|b| b.lines.iter_mut()).find(|l| l.id == id)
}

/// req を script と doc（gap・block_gap・gaps_inferred だけ）に当てる。1 件でも断れば、どちらも変えない
pub fn apply(script: &mut Script, doc: &mut ProjectDoc, req: &GapsSetReq) -> Result<Applied> {
    if req.items.is_empty() && req.gap.is_none() && req.block_gap.is_none() {
        return Err(bad_input("items・gap・block_gap のどれかを渡してください"));
    }
    let global = |name: &str, v: &Option<Value>| -> Result<Option<f64>> {
        v.as_ref()
            .map(|v| seconds(v).ok_or_else(|| bad_input(format!("{name} は 0 以上の秒の数にしてください（渡された値: {v}）"))))
            .transpose()
    };
    let gap = global("gap", &req.gap)?;
    let block_gap = global("block_gap", &req.block_gap)?;

    let mut out = Applied::default();
    let mut s = script.clone();
    let mut seen = HashSet::new();
    for (i, item) in req.items.iter().enumerate() {
        let at = |m: String| bad_input(format!("items[{i}]: {m}"));
        let missing = || not_found(format!("items[{i}]: 行 {} が無い（script_read の通し番号か id）", item.line));
        let id = crate::script::ops::line_id(&s, &item.line).ok_or_else(missing)?;
        let l = line_mut(&mut s, &id).ok_or_else(missing)?;
        if tts_key_text(&l.text).is_empty() {
            return Err(at(format!("行 {} は読み上げない行です（前の間は指定できません）", item.line)));
        }
        if !seen.insert(id.clone()) {
            return Err(at(format!("行 {} が 2 回指されています", item.line)));
        }
        let new = match &item.gap {
            None => return Err(at("gap がありません（秒の数か、既定に戻すなら null）".into())),
            Some(Value::Null) => None,
            Some(v) => Some(seconds(v).ok_or_else(|| at(format!("gap は 0 以上の秒の数か null にしてください（渡された値: {v}）")))?),
        };
        if l.gap_before != new {
            l.gap_before = new;
            out.changed += 1;
        }
        out.lines.push(id);
    }

    // ここまで来たら全部通ったので反映する
    let new_gap = gap.unwrap_or(doc.gap);
    let new_block = block_gap.unwrap_or(doc.block_gap);
    out.gaps_changed = new_gap != doc.gap || new_block != doc.block_gap;
    if out.gaps_changed {
        doc.gap = new_gap;
        doc.block_gap = new_block;
        doc.gaps_inferred = true;
    }
    *script = s;
    Ok(out)
}

// ---------------------------------------------------------------- 演出の cue との食い違い
/// 開始がずれている cue（i は 0 始まりの番号、d = 声の開始 − cue の開始）
#[derive(Serialize, Debug, PartialEq)]
pub struct CueOff {
    pub i: usize,
    pub cue: f64,
    pub voice: f64,
    pub d: f64,
    pub n: usize,
}

#[derive(Serialize, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CueDrift {
    /// 一番大きいずれ（秒、絶対値）
    pub max: f64,
    pub offs: Vec<CueOff>,
    pub n_lines: usize,
    pub n_cues: usize,
    /// ずれが無く、数も合っている
    pub ok: bool,
}

/// cue とみなすずれの許し（秒）
const CUE_TOL: f64 = 0.05;

/// 声の並びと cue の開始の食い違い。声を開始の順に並べて i 番目の cue と比べる。
/// 画面の cueDrift（ui/src/logic/voice.ts）と見本 ui_rules.json で縛っている（app/rules_fixture.rs）
pub fn cue_drift(layout: &[VoiceItem], cues: &[f64]) -> CueDrift {
    let mut items: Vec<&VoiceItem> = layout.iter().collect();
    items.sort_by(|a, b| a.start.total_cmp(&b.start).then(a.n.cmp(&b.n)));
    let mut offs = vec![];
    let mut max = 0.0f64;
    for (i, (it, &cue)) in items.iter().zip(cues).enumerate() {
        let d = it.start - cue;
        max = max.max(d.abs());
        if d.abs() > CUE_TOL {
            offs.push(CueOff { i, cue, voice: it.start, d, n: it.n });
        }
    }
    let ok = offs.is_empty() && items.len() == cues.len();
    CueDrift { max, offs, n_lines: items.len(), n_cues: cues.len(), ok }
}

/// files/script_cues.json の cue の開始。ファイルが無ければ None、読めなければ理由
fn read_cues(root: &std::path::Path) -> Result<Option<Vec<f64>>, String> {
    let p = root.join("files").join("script_cues.json");
    let text = match std::fs::read_to_string(&p) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
    };
    let t: ak_proto::CueTable = serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|e| e.to_string())?;
    Ok(Some(t.cues.iter().map(|c| c.start).collect()))
}

// ---------------------------------------------------------------- 返り
fn total(items: &[VoiceItem]) -> f64 {
    items.iter().fold(0.0, |m: f64, it| m.max(it.start + it.dur))
}

/// gaps_set の返り。script と after_gaps は直したあとのもの、before・after は前後の並び（台本の順）
pub fn report(
    script: &Script, applied: &Applied, before_gaps: (f64, f64), after_gaps: (f64, f64),
    before: &[VoiceItem], after: &[VoiceItem], cues: Result<Option<Vec<f64>>, String>,
) -> Value {
    let actual = gap_actuals(after);
    let start_of = |items: &[VoiceItem], id: &str| items.iter().find(|it| it.line_id == id).map(|it| r3(it.start));
    let mut warnings: Vec<String> = vec![];
    let mut lines = vec![];
    for id in &applied.lines {
        let mut n = 0;
        let found = script.blocks.iter().flat_map(|b| b.lines.iter()).find(|l| {
            n += 1;
            &l.id == id
        });
        let Some(l) = found else { continue };
        let mut o = json!({
            "n": n, "id": l.id, "sp": l.sp, "text": l.text,
            "gap_before": l.gap_before, "gap_actual": actual.get(id),
            "start_before": start_of(before, id), "start_after": start_of(after, id),
        });
        if l.start.is_some_and(f64::is_finite) {
            o["fixed_start"] = json!(true);
            if l.gap_before.is_some() {
                warnings.push(format!("{n} 行目は開始秒（start）が固定されているので、前の間は効きません（画面の「詰め直す」で固定を外せます）"));
            }
        }
        lines.push(o);
    }
    let (t0, t1) = (total(before), total(after));
    let mut note = vec![];
    if applied.changed == 0 && !applied.gaps_changed {
        note.push("今と同じ値なので、何も書いていません".to_string());
    }
    let cues = match cues {
        Ok(Some(c)) => {
            let d = cue_drift(after, &c);
            if !d.ok {
                note.push("演出の cue と食い違っています。export talk を書き出すと演出が新しい時刻を読みます".to_string());
            }
            let first = d.offs.first().map(|o| json!({"cue": o.i + 1, "n": o.n, "delta": r3(o.d)}));
            json!({"ok": d.ok, "max": r3(d.max), "off": d.offs.len(), "lines": d.n_lines, "cues": d.n_cues, "first": first})
        }
        Ok(None) => Value::Null,
        Err(e) => {
            warnings.push(format!("files/script_cues.json を読めないので、演出の cue と比べていません: {e}"));
            Value::Null
        }
    };
    let mut out = json!({
        "ok": true,
        "lines": lines,
        "total": {"before": r3(t0), "after": r3(t1), "delta": r3(t1 - t0)},
        "gap": {"before": before_gaps.0, "after": after_gaps.0},
        "block_gap": {"before": before_gaps.1, "after": after_gaps.1},
        "cues": cues,
        "warnings": warnings,
    });
    if !note.is_empty() {
        out["note"] = json!(note.join("。"));
    }
    out
}

/// 画面の知らせの文
fn toast_text(applied: &Applied, reason: &str) -> String {
    let mut parts = vec![];
    if applied.changed > 0 {
        parts.push(format!("{} 行", applied.changed));
    }
    if applied.gaps_changed {
        parts.push("全体の間隔".to_string());
    }
    let why = if reason.trim().is_empty() { String::new() } else { format!("（{}）", reason.trim()) };
    format!("Claude が行の間を直しました（{}）{why}", parts.join("・"))
}

// ---------------------------------------------------------------- 書く
/// 全部を確かめてから、間隔 → 台本の順に書く。台本の保存に失敗したら間隔を戻す
pub fn set(core: &Core, req: &GapsSetReq) -> Result<Value> {
    let root = core.root().ok_or_else(no_project)?;
    let mut doc = core.doc().ok_or_else(no_project)?;
    let mut script = core.script_or_new()?;
    let before_gaps = (doc.gap, doc.block_gap);
    let applied = apply(&mut script, &mut doc, req)?;
    let before = core.layout();

    if applied.changed > 0 || applied.gaps_changed {
        // 間隔は鍵の中で 3 項目だけ直す（画面の doc を丸ごと入れ替えない。並べ直しはあとで 1 回）
        let mut prev: Option<(f64, f64, bool)> = None;
        let restore = |core: &Core, prev: Option<(f64, f64, bool)>| -> Result<()> {
            let Some((gap, block_gap, inferred)) = prev else { return Ok(()) };
            core.update_doc_and_overrides(&root, |_, d, _| {
                (d.gap, d.block_gap, d.gaps_inferred) = (gap, block_gap, inferred);
                Ok(())
            })
        };
        let undo_failed = |e: anyhow::Error, r: Result<()>| match r {
            Ok(()) => e,
            Err(r) => e.context(format!("間隔は変わったままです（戻せませんでした: {r:#}）")),
        };
        if applied.gaps_changed {
            let wrote = core.update_doc_and_overrides(&root, |_, d, _| {
                prev = Some((d.gap, d.block_gap, d.gaps_inferred));
                // 渡されていない方は、読んだあとに画面が変えたかもしれないので触らない
                if req.gap.is_some() {
                    d.gap = doc.gap;
                }
                if req.block_gap.is_some() {
                    d.block_gap = doc.block_gap;
                }
                d.gaps_inferred = true;
                Ok(())
            });
            if let Err(e) = wrote {
                return Err(undo_failed(e, restore(core, prev)));
            }
        }
        if applied.changed > 0 {
            match core.save_script_from(script.clone(), None) {
                Ok(r) => core.emit("script", json!({"script": r["script"], "external": false})),
                Err(e) => return Err(undo_failed(e.context("台本を保存できませんでした"), restore(core, prev))),
            }
        } else {
            core.refresh_voice(false);
        }
        core.emit("toast", json!({"text": toast_text(&applied, &req.reason)}));
    }

    let after_doc = core.doc().ok_or_else(no_project)?;
    let after = core.layout();
    Ok(report(&script, &applied, before_gaps, (after_doc.gap, after_doc.block_gap), &before, &after, read_cues(&root)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::script::Block;
    use crate::voice::analysis::Analyses;
    use crate::voice::key::vkey;

    fn line(id: &str, text: &str) -> Line {
        Line { id: id.into(), sp: "トーク1".into(), text: text.into(), start: None, gap_before: None, memo: String::new() }
    }

    /// 通し番号 1=a 2=b（読み上げない）3=c 4=d。a に声の手直し
    fn script() -> Script {
        let b = |id: &str, lines| Block { id: id.into(), file: None, title: id.into(), lines, notes: String::new() };
        let mut s = Script { blocks: vec![b("b1", vec![line("a", "あ"), line("b", " ")]), b("b2", vec![line("c", "う"), line("d", "え")])], ..Default::default() };
        s.voice.insert("a".into(), json!({"sp": "トーク1", "text": "あ", "analyzed_text": "<x/>"}));
        s.params.insert("a".into(), json!({"sp": "トーク1", "text": "あ", "params": {"intonation": 1.2}}));
        s
    }

    fn req(v: Value) -> GapsSetReq {
        serde_json::from_value(v).unwrap()
    }

    fn gaps_of(s: &Script) -> Vec<Option<f64>> {
        s.blocks.iter().flat_map(|b| b.lines.iter()).map(|l| l.gap_before).collect()
    }

    #[test]
    fn sets_by_number_or_id_and_removes_with_null() {
        let (mut s, mut doc) = (script(), ProjectDoc::default());
        let keys: Vec<String> = s.blocks.iter().flat_map(|b| b.lines.iter()).map(|l| vkey(&l.sp, &l.text)).collect();
        let r = apply(&mut s, &mut doc, &req(json!({"items": [{"line": 3, "gap": 1.5}, {"line": "d", "gap": 6}, {"line": "#1", "gap": 0}]}))).unwrap();
        assert_eq!((r.lines.clone(), r.changed, r.gaps_changed), (vec!["c".to_string(), "d".into(), "a".into()], 3, false));
        assert_eq!(gaps_of(&s), [Some(0.0), None, Some(1.5), Some(6.0)]);
        assert!(!doc.gaps_inferred);
        // 行の id・手直し・声の鍵は変わらない
        assert_eq!(s.blocks.iter().flat_map(|b| b.lines.iter()).map(|l| vkey(&l.sp, &l.text)).collect::<Vec<_>>(), keys);
        assert_eq!((s.voice.clone(), s.params.clone()), (script().voice, script().params));
        assert_eq!(s.voice_of(&s.blocks[0].lines[0]), Some("<x/>"));
        // 同じ値なら変わった行に数えない。null で消える
        let r = apply(&mut s, &mut doc, &req(json!({"items": [{"line": "c", "gap": 1.5}, {"line": "d", "gap": null}]}))).unwrap();
        assert_eq!(r.changed, 1);
        assert_eq!(gaps_of(&s), [Some(0.0), None, Some(1.5), None]);
    }

    #[test]
    fn global_gaps_only() {
        let (mut s, mut doc) = (script(), ProjectDoc::default());
        let r = apply(&mut s, &mut doc, &req(json!({"block_gap": 1.0}))).unwrap();
        assert_eq!((r.changed, r.gaps_changed, doc.gap, doc.block_gap, doc.gaps_inferred), (0, true, 0.3, 1.0, true));
        // 今と同じ値だけなら変わらない（gaps_inferred も触らない）
        let mut doc = ProjectDoc::default();
        let r = apply(&mut s, &mut doc, &req(json!({"gap": 0.3}))).unwrap();
        assert_eq!((r.gaps_changed, doc.gaps_inferred), (false, false));
    }

    #[test]
    fn bad_requests_change_nothing() {
        let good = json!({"line": "c", "gap": 2});
        let cases = [
            (json!({}), "どれか"),
            (json!({"items": []}), "どれか"),
            (json!({"items": [good, {"line": "zz", "gap": 1}]}), "items[1]: 行 \"zz\" が無い"),
            (json!({"items": [good, {"line": 9, "gap": 1}]}), "items[1]"),
            (json!({"items": [good, {"gap": 1}]}), "items[1]"),
            (json!({"items": [good, {"line": 2, "gap": 1}]}), "読み上げない行"),
            (json!({"items": [good, {"line": 3, "gap": 1}]}), "2 回"),
            (json!({"items": [good, {"line": "d"}]}), "gap がありません"),
            (json!({"items": [good, {"line": "d", "gap": "1"}]}), "items[1]: gap は"),
            (json!({"items": [good, {"line": "d", "gap": -0.1}]}), "items[1]: gap は"),
            (json!({"items": [good], "gap": null}), "gap は"),
            (json!({"items": [good], "gap": "0.5"}), "gap は"),
            (json!({"items": [good], "block_gap": -1}), "block_gap は"),
            (json!({"gap": 1, "items": [{"line": "zz", "gap": 1}]}), "無い"),
        ];
        for (v, want) in cases {
            let (mut s, mut doc) = (script(), ProjectDoc::default());
            let e = format!("{:#}", apply(&mut s, &mut doc, &req(v.clone())).unwrap_err());
            assert!(e.contains(want), "{v}: {e}");
            assert_eq!(gaps_of(&s), [None; 4], "{v}");
            assert_eq!((doc.gap, doc.block_gap, doc.gaps_inferred), (0.3, 0.3, false), "{v}");
        }
    }

    #[test]
    fn report_shows_before_after_fixed_start_and_cues() {
        let (mut s, mut doc) = (script(), ProjectDoc::default());
        s.blocks[1].lines[1].start = Some(10.0);
        let lay = |s: &Script| crate::voice::layout::layout(s, &Analyses::default(), 0.3, 0.3).items;
        let before = lay(&s);
        let applied = apply(&mut s, &mut doc, &req(json!({"items": [{"line": 3, "gap": 1.5}, {"line": 4, "gap": 2}]}))).unwrap();
        let after = lay(&s);
        let cues: Vec<f64> = before.iter().map(|x| x.start).collect();
        let v = report(&s, &applied, (0.3, 0.3), (0.3, 0.3), &before, &after, Ok(Some(cues)));
        let x = &v["lines"][0];
        assert_eq!((x["n"].clone(), x["id"].clone(), x["gap_before"].clone(), x["gap_actual"].clone()), (json!(3), json!("c"), json!(1.5), json!(1.5)));
        assert_eq!((x["start_before"].clone(), x["start_after"].clone()), (json!(1.1), json!(2.3)));
        assert!(x.get("fixed_start").is_none());
        assert_eq!(v["lines"][1]["fixed_start"], true);
        assert_eq!(v["warnings"].as_array().unwrap().len(), 1);
        assert_eq!(v["total"], json!({"before": 10.8, "after": 10.8, "delta": 0.0}));
        assert_eq!(v["cues"], json!({"ok": false, "max": 1.2, "off": 1, "lines": 3, "cues": 3, "first": {"cue": 2, "n": 3, "delta": 1.2}}));
        assert!(v["note"].as_str().unwrap().contains("export talk"));
        // cue の表が無い・読めない
        let v = report(&s, &applied, (0.3, 0.3), (0.3, 0.3), &before, &after, Ok(None));
        assert!(v["cues"].is_null() && v.get("note").is_none());
        let v = report(&s, &applied, (0.3, 0.3), (0.3, 0.3), &before, &after, Err("壊れています".into()));
        assert!(v["cues"].is_null() && v["warnings"].to_string().contains("壊れています"));
    }

    #[test]
    fn toast_says_what_changed() {
        let a = Applied { lines: vec![], changed: 7, gaps_changed: true };
        assert_eq!(toast_text(&a, " 章の頭 "), "Claude が行の間を直しました（7 行・全体の間隔）（章の頭）");
        let a = Applied { lines: vec![], changed: 0, gaps_changed: true };
        assert_eq!(toast_text(&a, ""), "Claude が行の間を直しました（全体の間隔）");
    }
}
