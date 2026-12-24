//! 台本 → 演出の入力（files/script.srt・talk/）の書き出しと、cue 番号がずれたときのキーの付け替え、
//! cue の時刻が変わったときの録画の追従（計算は follow.rs）。

use crate::core::Core;
use crate::project::{Project, ProjectDoc};
use crate::script::rekey;
use super::follow::{self, Moved};
use super::{ms, sorted_layout, srt_time};
use crate::voice::layout::VoiceItem;
use ak_proto::{Cue, CueTable};
use anyhow::{bail, Context, Result};
use serde_json::{json, Map, Value};
use std::path::Path;
use std::sync::Arc;

// ======================================================================= 台本 → 演出の入力
pub fn export_talk(core: &Arc<Core>, shift_media: bool) -> Result<Value> {
    let root = core.root().ok_or_else(crate::app::error::no_project)?;
    let items = sorted_layout(core);
    if items.is_empty() {
        bail!("書き出すセリフがありません");
    }
    let missing: Vec<usize> = items.iter().filter(|i| i.audio.is_none()).map(|i| i.n).collect();
    if !missing.is_empty() {
        bail!("まだ音声を作っていない行があります（行 {:?}）。先にすべての行の音声を作ってください", &missing[..missing.len().min(12)]);
    }
    let cache = root.join("voice_cache");
    // 1. voice_out/（台本エディタの書き出しと同じ。フルWAV・話者別・SRT）
    let body = json!({"name": "talk", "items": items.iter().map(|it| json!({
        "id": it.audio, "speaker": it.sp, "subtitle": it.text, "start": (it.start * 1000.0).round() / 1000.0
    })).collect::<Vec<_>>()});
    let assembled = core.voice.post("/api/assemble", &body).ok();

    // 2. files/script.srt（[話者] 付き）と files/talk/
    let files = root.join("files");
    std::fs::create_dir_all(&files)?;
    let srt_p = files.join("script.srt");
    let (srt, cues) = talk_files(&items);
    let mut warn = vec![];
    // 前の script.srt と今のセリフ（cue 番号がずれたら、script.srt を書いたあとで演出クリップのキーを付け替える。旧#38）
    let mut rekey: Option<Rekey> = None;
    match std::fs::read(&srt_p) {
        Ok(bytes) => {
            let old_cow = String::from_utf8_lossy(&bytes);
            let utf8 = matches!(old_cow, std::borrow::Cow::Borrowed(_));
            let old = old_cow.into_owned();
            if old != srt {
                let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S-%3f");
                if let Err(e) = std::fs::write(files.join(format!("script_{stamp}.srt")), &bytes) {
                    warn.push(format!("前の script.srt の控えを保存できませんでした: {}", crate::app::error::reason(e)));
                }
                // cue 番号のずれ（タイムラインの c(n) が別のセリフを指すようになる）
                const SKIP: &str = "ので、演出の調整と差し込んだ録画のキーを付け替えていません。調整と録画が外れていないか確かめてください";
                match (utf8, crate::script::rekey::srt_lines(&old), crate::script::rekey::srt_lines(&srt)) {
                    (false, _, _) => warn.push(format!("前の script.srt が UTF-8 ではない{SKIP}")),
                    (_, None, _) => warn.push(format!("前の script.srt の cue を読めなかった（番号が 1 から順に並んでいない・3 行に満たない cue がある）{SKIP}")),
                    (_, _, None) => warn.push(format!("書き出す script.srt の cue を読めなかった（セリフに空行が入っているなど）{SKIP}")),
                    (_, Some(old_txt), Some(new_txt)) => {
                        if let Some(k) = (0..old_txt.len().min(new_txt.len())).find(|&k| old_txt[k] != new_txt[k]) {
                            warn.push(format!("cue {} から文が変わりました（前: {} / 今: {}）", k + 1, old_txt[k], new_txt[k]));
                        }
                        if old_txt.len() != new_txt.len() {
                            warn.push(format!("cue の数が {} → {} に変わりました。タイムラインの c(n)・s(n, …) の番号を見直してください",
                                              old_txt.len(), new_txt.len()));
                        }
                        if old_txt.is_empty() && !new_txt.is_empty() {
                            warn.push(format!("前の script.srt に cue が無い{SKIP}"));
                        } else if old_txt != new_txt {
                            rekey = Some(Rekey { map: crate::script::rekey::cue_map(&old_txt, &new_txt), old_txt, new_txt });
                        }
                    }
                }
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => warn.push(format!("前の script.srt を読めなかったので、演出の調整と差し込んだ録画のキーを付け替えていません: {}", crate::app::error::reason(e))),
    }
    let talk = files.join("talk");
    let width = if items.len() >= 100 { 3 } else { 2 };
    // 一時フォルダに作ってから入れ替える（途中で失敗しても、前の talk/ は半端にならない。NEW-3）。
    // 番号がずれると別のセリフが残るので、前の talk/ の中身は使わずに作り直す
    let tmp = files.join(".talk.tmp");
    let _ = std::fs::remove_dir_all(&tmp);
    let built = (|| -> Result<()> {
        for (i, it) in items.iter().enumerate() {
            let d = tmp.join(&it.sp);
            std::fs::create_dir_all(&d)?;
            let stem = format!("{:0width$}", i + 1, width = width);
            let Some(audio) = it.audio.as_ref() else {
                bail!("行 {} の音声がありません", i + 1);
            };
            let src = cache.join(format!("{audio}.wav"));
            std::fs::copy(&src, d.join(format!("{stem}.wav"))).with_context(|| format!("{}", src.display()))?;
            std::fs::write(d.join(format!("{stem}.txt")), &it.text)?;
        }
        Ok(())
    })();
    if let Err(e) = built {
        let _ = std::fs::remove_dir_all(&tmp);
        return Err(e);
    }
    let old = files.join(".talk.old");
    let _ = std::fs::remove_dir_all(&old);
    if talk.exists() {
        std::fs::rename(&talk, &old).with_context(|| format!("{} を入れ替えられません（開いているアプリを閉じてください）", talk.display()))?;
    }
    if let Err(e) = std::fs::rename(&tmp, &talk) {
        let _ = std::fs::rename(&old, &talk);
        return Err(anyhow::Error::new(e).context(format!("{} を入れ替えられません", talk.display())));
    }
    let _ = std::fs::remove_dir_all(&old);
    // 行ごとのメモ（Claude 向け）。cue は script.srt の番号。メモが無ければ [] にして、古いメモを残さない。
    // 表より先に書く（表を書いた後で失敗すると、録画を動かさないまま終わってしまう）
    let script = core.script();
    let memos: Vec<Value> = items
        .iter()
        .enumerate()
        .filter_map(|(i, it)| {
            let memo = script.as_ref().and_then(|s| crate::script::ops::memo_of(s, &it.line_id))?;
            (!memo.is_empty()).then(|| json!({"cue": i + 1, "sp": it.sp, "text": it.text, "memo": memo}))
        })
        .collect();
    let memo_p = files.join("script_memo.json");
    crate::settings::write_atomic(&memo_p, serde_json::to_string_pretty(&memos)?)?;
    // script_cues.json（演出の fxkit が読む cue の表）と script.srt は talk/ ができてから書く（片方だけ新しくならないように）
    let cues_p = files.join("script_cues.json");
    let old_table = write_tables(&files, &cues, &srt, &mut warn)?;
    // script.srt はもう新しいので、付け替えや録画の移動に失敗しても書き出しは失敗にせず、errors で知らせる（画面はエラーの知らせで出す）
    let mut errors: Vec<String> = vec![];
    let has_clips = core.doc().is_some_and(|d| has_clips(&d));
    let mut moved = vec![];
    if rekey.is_some() || has_clips {
        let follow = Follow { old: old_table, new: cues, shift_media };
        moved = apply_changes(
            |f| core.update_doc_and_overrides(&root, |p, d, o| f(p, d, o)),
            || core.doc(),
            |detail| core.engine.push_log(detail),
            rekey,
            follow,
            &mut warn,
            &mut errors,
        );
    }
    if !errors.is_empty() {
        // Claude（MCP）から書き出したときも画面に出るように、Rust から知らせる
        core.emit("toast", json!({"text": errors.join("\n"), "kind": "error", "ms": 30000}));
    }
    Ok(json!({"srt": srt_p, "cues_json": cues_p, "memo": memo_p, "talk": talk, "cues": items.len(),
              "media_shift": {"moved": moved.len(), "clips": moved},
              "warnings": warn, "errors": errors, "voice_out": assembled}))
}

/// 前の版の cue の表（files/script_cues.json）
enum OldTable {
    Missing,
    /// 読めない理由
    Broken(String),
    Read(CueTable),
}

/// 新しい表を書く前に前の表を読み、script_cues.json と script.srt を書く（前の表を返す）。
/// srt は前の版との突き合わせ（rekey）に使うので、表を先に書く。srt を書けなければ表を戻す
/// （表だけ新しくなると、次の書き出しで録画を動かせない）
fn write_tables(files: &Path, cues: &CueTable, srt: &str, warn: &mut Vec<String>) -> Result<OldTable> {
    let cues_p = files.join("script_cues.json");
    let (old, bytes) = match std::fs::read(&cues_p) {
        Ok(b) => {
            let parsed = serde_json::from_slice::<CueTable>(&b).map_err(|e| e.to_string()).and_then(|t| {
                if t.cues.is_empty() { Err("cue がありません".to_string()) } else { Ok(t) }
            });
            match parsed {
                Ok(t) => (OldTable::Read(t), Some(b)),
                Err(why) => {
                    // 読めない表は、上書きする前に写しを残す
                    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S-%3f");
                    if let Err(e) = std::fs::write(files.join(format!("script_cues_{stamp}.json")), &b) {
                        warn.push(format!("前の script_cues.json の控えを保存できませんでした: {}", crate::app::error::reason(e)));
                    }
                    (OldTable::Broken(why), Some(b))
                }
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (OldTable::Missing, None),
        Err(e) => (OldTable::Broken(crate::app::error::reason(e)), None),
    };
    crate::settings::write_atomic(&cues_p, serde_json::to_string_pretty(cues)?)?;
    let srt_p = files.join("script.srt");
    if let Err(e) = crate::settings::write_atomic(&srt_p, srt) {
        let back = match (&old, &bytes) {
            (_, Some(b)) => crate::settings::write_atomic(&cues_p, b),
            (OldTable::Missing, None) => std::fs::remove_file(&cues_p),
            _ => Ok(()),
        };
        let mut e = anyhow::Error::new(e).context(format!("{} を書けません", srt_p.display()));
        if back.is_err() {
            e = e.context("script_cues.json だけが新しくなりました（差し込んだ録画の位置は手で合わせてください）");
        }
        return Err(e);
    }
    Ok(old)
}

/// セリフの並びから script.srt の中身と cue の表を作る（時刻は同じミリ秒の丸め）
fn talk_files(items: &[VoiceItem]) -> (String, CueTable) {
    let mut srt = String::new();
    let mut cues = Vec::with_capacity(items.len());
    for (i, it) in items.iter().enumerate() {
        srt += &format!("{}\n{} --> {}\n[{}] {}\n\n", i + 1, srt_time(it.start), srt_time(it.start + it.dur), it.sp, it.text);
        cues.push(Cue {
            n: i as i64 + 1,
            start: ms(it.start) as f64 / 1000.0,
            end: ms(it.start + it.dur) as f64 / 1000.0,
            text: it.text.clone(),
            speaker: it.sp.clone(),
        });
    }
    (srt, CueTable { cues })
}

/// cue 番号がずれたときの、fx/studio_overrides.json と project.json の nests のキー（部品名@c<cue>#<順番>）の付け替え（旧#38）
struct Rekey {
    map: rekey::CueMap,
    old_txt: Vec<String>,
    new_txt: Vec<String>,
}

/// 付け替える前の内容を、日時つきの名前で同じフォルダに保存する（保存したファイル名を返す）
fn save_backup(p: &Path, stamp: &str, v: &impl serde::Serialize) -> Result<String> {
    let name = format!("{}_{stamp}.json", p.file_stem().and_then(|s| s.to_str()).unwrap_or("backup"));
    let out = p.with_file_name(&name);
    if let Some(d) = out.parent() {
        std::fs::create_dir_all(d)?;
    }
    crate::settings::write_atomic(&out, serde_json::to_string_pretty(v)?)
        .with_context(|| format!("付け替えの前に {} の控えを保存できませんでした", out.display()))?;
    Ok(name)
}

/// キーの一覧（多いときは 12 個まで）
fn key_list<S: AsRef<str>>(keys: &[S]) -> String {
    let mut s = keys.iter().take(12).map(|k| k.as_ref()).collect::<Vec<_>>().join(", ");
    if keys.len() > 12 {
        s += &format!(" ほか {} 件", keys.len() - 12);
    }
    s
}

/// 録画の追従に使うもの
struct Follow {
    old: OldTable,
    new: CueTable,
    /// false なら動かさない（動くはずの本数だけ知らせる）
    shift_media: bool,
}

fn has_clips(doc: &ProjectDoc) -> bool {
    doc.nests.values().any(|n| n.clip_count() > 0)
}

/// project.json と微調整を読んで書き換える 1 回（本番は `Core::update_doc_and_overrides`）の中でする処理
type Edit<'a> = dyn FnMut(&Project, &mut ProjectDoc, &mut Map<String, Value>) -> Result<()> + 'a;

/// 書き換えの予定と、残した控え
#[derive(Default)]
struct Planned {
    ov: rekey::Plan,
    nest: rekey::Plan,
    n_ov: usize,
    saved: Vec<String>,
    shift: follow::Shift,
}

/// script.srt と cue の表を書いたあとで、キーの付け替えと録画の移動を 1 回の保存でする。
/// 付け替えた数などは warn、失敗は errors に入れ、動かした録画を返す
fn apply_changes(
    update: impl FnOnce(&mut Edit) -> Result<()>,
    current: impl FnOnce() -> Option<ProjectDoc>,
    log: impl FnOnce(String),
    rekey: Option<Rekey>,
    follow: Follow,
    warn: &mut Vec<String>,
    errors: &mut Vec<String>,
) -> Vec<Moved> {
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S-%3f").to_string();
    let mut planned: Option<Planned> = None;
    let mut has = false;
    // 控えは、書き換えるのと同じ鍵の中で、今の内容から保存する（保存できなければ何も変えない）
    let res = update(&mut |project, doc, ov| {
        let (ov_path, project_path) = (project.overrides_path(), project.studio_dir().join("project.json"));
        has = has_clips(doc);
        let p = planned.insert(Planned::default());
        if let Some(r) = &rekey {
            let n_old = r.old_txt.len();
            let ov_keys: Vec<String> = ov.keys().cloned().collect();
            p.ov = rekey::plan(&ov_keys, &r.map, n_old);
            p.nest = rekey::plan(doc.nests.keys(), &r.map, n_old);
        }
        // 録画を動かす計算は、付け替える前のキーでする
        if let OldTable::Read(old) = &follow.old {
            p.shift = follow::plan(old, &follow.new, &follow::table_map(old, &follow.new), &doc.nests, &p.nest);
        }
        let moving = follow.shift_media && !p.shift.moves.is_empty();
        if !p.nest.is_empty() || moving {
            p.saved.push(save_backup(&project_path, &stamp, &*doc)?);
        }
        if !p.ov.is_empty() {
            p.saved.push(save_backup(&ov_path, &stamp, &*ov)?);
        }
        // 録画を差し込んだ窓の no_placeholder（自動で書く印）だけのものは、調整の数に入れない
        let auto_only = |k: &str| ov.get(k).and_then(|v| v.as_object()).map(|o| o.keys().all(|x| x == "no_placeholder")).unwrap_or(false);
        p.n_ov = p.ov.renamed.iter().filter(|(o, _)| !auto_only(o)).count();
        if moving {
            follow::apply(&mut doc.nests, &p.shift);
        }
        rekey::apply(&mut doc.nests, &p.nest);
        rekey::apply_json(ov, &p.ov);
        Ok(())
    });
    // 鍵を取る前に失敗したとき（planned が無い）は、何を書き換えるはずだったか分からない
    let ran = planned.is_some();
    let p = planned.unwrap_or_default();
    let moved: Vec<Moved> = if follow.shift_media { p.shift.moves.iter().map(|m| m.info.clone()).collect() } else { vec![] };
    if let Err(e) = res {
        // project.json を保存した後（studio_overrides.json の保存）で失敗したときは、録画はもう動いている
        let done = !moved.is_empty()
            && current().is_some_and(|d| {
                moved.iter().all(|m| {
                    d.nests.get(&m.key).is_some_and(|n| n.tracks.iter().flat_map(|t| &t.clips).any(|c| c.id == m.clip_id && c.start == m.to))
                })
            });
        let mut details = vec![];
        let mut push = |head: &str, tail: &str| {
            let (text, detail) = crate::app::error::notice_text(head, &e);
            details.push(detail);
            errors.push(format!("{text}{tail}"));
        };
        if done {
            push("演出の調整を保存できませんでした", "");
        } else {
            let rekeying = rekey.is_some() && (!ran || !p.ov.is_empty() || !p.nest.is_empty());
            let shifting = follow.shift_media && (!moved.is_empty() || (!ran && has_old(&follow)));
            if rekeying {
                push("演出の調整と差し込んだ録画のキーを付け替えられませんでした", "");
            }
            if shifting {
                push("録画を動かせませんでした", "（cue の表はもう新しいので、次の書き出しでは動きません。録画の位置は手で合わせてください）");
            }
            // どちらでもないのに失敗したときも黙らない
            if !rekeying && !shifting {
                push("差し込んだ録画を書き換えられませんでした", "");
            }
        }
        log(details.join("\n"));
        if !done {
            return vec![];
        }
    }
    let saved = if p.saved.is_empty() { String::new() } else { format!("前の内容は {} に保存しました。", p.saved.join("・")) };
    if let Some(r) = &rekey {
        rekey_warnings(r, &p, &saved, warn);
    }
    follow_warnings(&follow, has, &p, &moved, warn);
    moved
}

fn has_old(f: &Follow) -> bool {
    matches!(&f.old, OldTable::Read(old) if *old != f.new)
}

fn rekey_warnings(r: &Rekey, p: &Planned, saved: &str, warn: &mut Vec<String>) {
    let (ov_plan, nest_plan) = (&p.ov, &p.nest);
    let n_nest = nest_plan.renamed.len();
    if p.n_ov + n_nest > 0 {
        warn.push(format!("cue 番号が変わったので、演出の調整 {} 件・差し込んだ録画 {n_nest} 件のキーを新しい番号に付け替えました。{saved}\
                           演出のコードの c(n) を新しい番号に直すと、同じクリップに付きます（直すまでは別のクリップに付いて見えます）", p.n_ov));
    }
    // 文が変わった行に付け替えたもの（同じ場面か、目で確かめてもらう）
    let mut changed: Vec<String> = ov_plan
        .renamed
        .iter()
        .chain(&nest_plan.renamed)
        .filter(|(o, n)| {
            let cue = |k: &str| rekey::parse_key(k).map(|(_, c, _)| c);
            match (cue(o), cue(n)) {
                (Some(a), Some(b)) => r.old_txt.get(a - 1) != r.new_txt.get(b - 1),
                _ => false,
            }
        })
        .map(|(o, n)| format!("{o} → {n}"))
        .collect();
    changed.sort();
    changed.dedup();
    if !changed.is_empty() {
        warn.push(format!("文が変わった行に付け替えたキーがあります。同じ場面か確かめてください: {}", key_list(&changed)));
    }
    let mut kept: Vec<&String> = ov_plan.kept.iter().chain(&nest_plan.kept).collect();
    kept.sort();
    kept.dedup();
    if !kept.is_empty() {
        warn.push(format!("削除した行に付いていた調整・録画は付け替えられませんでした（前のキーのまま残しています）: {}", key_list(&kept)));
    }
    let mut dropped: Vec<&String> = ov_plan.dropped.iter().chain(&nest_plan.dropped).collect();
    dropped.sort();
    dropped.dedup();
    if !dropped.is_empty() {
        warn.push(format!("付け替えたキーと重なったので、次の調整・録画を削除しました: {}。{saved}", key_list(&dropped)));
    }
}

fn follow_warnings(f: &Follow, has: bool, p: &Planned, moved: &[Moved], warn: &mut Vec<String>) {
    if !has {
        return;
    }
    if !f.shift_media {
        if !p.shift.moves.is_empty() {
            warn.push(format!("shift_media: false なので、差し込んだ録画 {} 本は動かしていません（cue の時刻とずれています）", p.shift.moves.len()));
        }
        return;
    }
    match &f.old {
        OldTable::Missing => warn.push("前の cue の表（files/script_cues.json）が無いので、差し込んだ録画は動かしていません。位置を確かめてください".into()),
        OldTable::Broken(why) => warn.push(format!("前の cue の表（files/script_cues.json）を読めないので、差し込んだ録画は動かしていません。位置を確かめてください: {why}")),
        OldTable::Read(_) => {}
    }
    if !moved.is_empty() {
        // 録画を動かすときは、必ず project.json の控えが最初にある
        let backup = p.saved.first().map(String::as_str).unwrap_or_default();
        warn.push(format!("cue の時刻に合わせて、差し込んだ録画 {} 本を動かしました。前の内容は {backup} に保存しました（先に手で合わせていた回は控えの位置に戻してください。shift_media: false で止められます）", moved.len()));
    }
    if !p.shift.unmapped.is_empty() {
        warn.push(format!("対応する cue が無いので、次の録画は動かしていません: {}", key_list(&p.shift.unmapped)));
    }
    if !p.shift.clamped.is_empty() {
        warn.push(format!("0 秒より前になるので、次の録画は 0 秒で止めました: {}", key_list(&p.shift.clamped)));
    }
    if !p.shift.split.is_empty() {
        warn.push(format!("切り替えでつながった録画が違う秒数だけ動いたので、つなぎ目を確かめてください: {}", key_list(&p.shift.split)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(n: usize, sp: &str, text: &str, start: f64, dur: f64) -> VoiceItem {
        VoiceItem { line_id: format!("l{n}"), n, sp: sp.into(), text: text.into(), start, dur, audio: None, block: String::new(), key: String::new() }
    }

    fn sample() -> Vec<VoiceItem> {
        vec![
            item(1, "トーク1", "こんにちは 世界", 0.0, 1.5),
            item(2, "トーク2", "二行目です。", 1.5, 0.1235),
            item(3, "トーク1", "さいごの  行", 1.6235, 3.0005),
        ]
    }

    fn fixture(name: &str) -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name)
    }

    /// 見本（script_cues.json・script_cues.srt）と一字一句同じ。fxkit/test_timeline.py も同じ見本の JSON を読む。
    /// 書き出しの形を変えたときは AK_UPDATE_FIXTURES=1 で作り直し、fxkit 側のテストも通ることを確かめる
    #[test]
    fn talk_files_match_fixtures() {
        let (srt, cues) = talk_files(&sample());
        let json = serde_json::to_string_pretty(&cues).unwrap();
        if std::env::var("AK_UPDATE_FIXTURES").is_ok() {
            std::fs::write(fixture("script_cues.json"), &json).unwrap();
            std::fs::write(fixture("script_cues.srt"), &srt).unwrap();
        }
        let read = |n: &str| std::fs::read_to_string(fixture(n)).unwrap().replace("\r\n", "\n");
        assert_eq!(json, read("script_cues.json"), "script_cues.json が見本と違います。`AK_UPDATE_FIXTURES=1 cargo test -p ak-studio` で作り直し、`npm test`（ui_rules）/ `python tools/test_py.py fxkit`（ease・trans・glitch・script_cues）も通してください");
        assert_eq!(srt, read("script_cues.srt"), "script_cues.srt が見本と違います。`AK_UPDATE_FIXTURES=1 cargo test -p ak-studio` で作り直し、`npm test`（ui_rules）/ `python tools/test_py.py fxkit`（ease・trans・glitch・script_cues）も通してください");
    }

    #[test]
    fn cue_times_round_like_srt() {
        let (srt, cues) = talk_files(&sample());
        assert_eq!(cues.cues[1].end, 1.624);
        assert!(srt.contains("00:00:01,500 --> 00:00:01,624"));
        assert_eq!(cues.cues[2].end, 4.624);
        assert_eq!(cues.cues[0].n, 1);
        assert_eq!(cues.cues[2].speaker, "トーク1");
    }

    /// srt を rekey の読み方で読むと、表の `[speaker] text` と同じ並びになる
    #[test]
    fn srt_and_table_agree() {
        let (srt, cues) = talk_files(&sample());
        let lines = crate::script::rekey::srt_lines(&srt).unwrap();
        let want: Vec<String> = cues.cues.iter().map(|c| format!("[{}] {}", c.speaker, c.text)).collect();
        assert_eq!(lines, want);
    }

    // ------------------------------------------------------------ 録画の追従（表の読み書き〜1 回の保存）

    use crate::export::follow::tests::{nest, table};

    /// 一時フォルダの回。`export` は export_talk の、表を書いてから録画を動かすところまで
    struct Ep {
        dir: std::path::PathBuf,
        project: Project,
        ov: Map<String, Value>,
    }

    struct Out {
        moved: Vec<Moved>,
        warn: Vec<String>,
        errors: Vec<String>,
        /// project.json を保存したか
        saved: bool,
    }

    /// 保存の失敗のさせ方
    #[derive(Clone, Copy, PartialEq)]
    enum Fail {
        No,
        /// project.json を保存できない（何も変わらない）
        Project,
        /// project.json の保存の後（演出の調整）で失敗する
        Overrides,
    }

    impl Ep {
        fn new(tag: &str) -> Ep {
            let dir = std::env::temp_dir().join(format!("aks-follow-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(dir.join("files")).unwrap();
            let project = Project::open(&dir).unwrap();
            Ep { dir, project, ov: Map::new() }
        }

        fn add(&mut self, key: &str, clips: &[(&str, f64)]) {
            self.project.doc.nests.insert(key.into(), nest(clips));
        }

        fn starts(&self, key: &str) -> Vec<f64> {
            self.project.doc.nests[key].tracks[0].clips.iter().map(|c| c.start).collect()
        }

        fn backups(&self) -> usize {
            std::fs::read_dir(self.dir.join("studio"))
                .map(|d| d.filter_map(|e| e.ok()).filter(|e| e.file_name().to_string_lossy().starts_with("project_")).count())
                .unwrap_or(0)
        }

        fn export(&mut self, new: &CueTable, shift_media: bool, rekey: Option<Rekey>, fail: Fail) -> Out {
            let mut warn = vec![];
            let mut errors = vec![];
            let srt: String = new.cues.iter().map(|c| format!("{}\n0 --> 1\n[{}] {}\n\n", c.n, c.speaker, c.text)).collect();
            let old = write_tables(&self.dir.join("files"), new, &srt, &mut warn).unwrap();
            let Ep { project, ov, .. } = self;
            let before = project.doc.clone();
            let mut doc = project.doc.clone();
            let mut saved = false;
            let current = std::cell::RefCell::new(before.clone());
            let moved = apply_changes(
                |f| {
                    f(project, &mut doc, ov)?;
                    if fail == Fail::Project {
                        bail!("project.json を保存できませんでした");
                    }
                    if serde_json::to_value(&doc)? != serde_json::to_value(&before)? {
                        project.doc = doc.clone();
                        project.save()?;
                        saved = true;
                        *current.borrow_mut() = doc.clone();
                    }
                    if fail == Fail::Overrides {
                        bail!("演出の調整を保存できませんでした");
                    }
                    Ok(())
                },
                || Some(current.borrow().clone()),
                |_| {},
                rekey,
                Follow { old, new: new.clone(), shift_media },
                &mut warn,
                &mut errors,
            );
            Out { moved, warn, errors, saved }
        }
    }

    impl Drop for Ep {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    const BEFORE: &[(&str, f64)] = &[("一", 0.0), ("二", 2.0), ("三", 4.0)];
    const AFTER: &[(&str, f64)] = &[("一", 0.0), ("二", 3.5), ("三", 5.5)];

    /// 最初の書き出し（表だけができる）を済ませた回
    fn exported(tag: &str) -> Ep {
        let mut e = Ep::new(tag);
        let first = e.export(&table(BEFORE), true, None, Fail::No);
        assert!(first.warn.is_empty() && first.errors.is_empty() && !first.saved);
        e.add("RecWindow@c2#1", &[("a", 2.5)]);
        e
    }

    #[test]
    fn second_export_does_not_move_again() {
        let mut e = exported("twice");
        let out = e.export(&table(AFTER), true, None, Fail::No);
        assert_eq!(out.moved, vec![Moved { key: "RecWindow@c2#1".into(), clip_id: "a".into(), cue: 2, from: 2.5, to: 4.0 }]);
        assert!(out.saved && out.errors.is_empty());
        assert_eq!(e.starts("RecWindow@c2#1"), vec![4.0]);
        assert_eq!(e.backups(), 1);
        assert_eq!(out.warn.len(), 1);
        assert!(out.warn[0].contains("録画 1 本を動かしました") && out.warn[0].contains("project_"), "{}", out.warn[0]);
        // 保存されている
        assert_eq!(Project::open(&e.dir).unwrap().doc.nests["RecWindow@c2#1"].tracks[0].clips[0].start, 4.0);
        // 同じ並びで書き出し直しても動かない・保存も控えもしない
        let again = e.export(&table(AFTER), true, None, Fail::No);
        assert!(again.moved.is_empty() && again.warn.is_empty() && !again.saved);
        assert_eq!(e.starts("RecWindow@c2#1"), vec![4.0]);
        assert_eq!(e.backups(), 1);
    }

    /// 行を足したとき: キーの付け替えと移動を 1 回の保存で。控えは 1 つ
    #[test]
    fn rekey_and_shift_together() {
        let mut e = exported("rekey");
        let new = table(&[("一", 0.0), ("足した行", 2.0), ("二", 3.5), ("三", 5.5)]);
        let txt = |t: &CueTable| t.cues.iter().map(|c| format!("[{}] {}", c.speaker, c.text)).collect::<Vec<_>>();
        let (old_txt, new_txt) = (txt(&table(BEFORE)), txt(&new));
        let r = Rekey { map: rekey::cue_map(&old_txt, &new_txt), old_txt, new_txt };
        let out = e.export(&new, true, Some(r), Fail::No);
        assert_eq!(out.moved, vec![Moved { key: "RecWindow@c3#1".into(), clip_id: "a".into(), cue: 3, from: 2.5, to: 4.0 }]);
        assert_eq!(e.starts("RecWindow@c3#1"), vec![4.0]);
        assert_eq!(e.backups(), 1);
        assert!(out.warn.iter().any(|w| w.contains("キーを新しい番号に付け替えました")));
        assert!(out.warn.iter().any(|w| w.contains("録画 1 本を動かしました")));
    }

    #[test]
    fn shift_media_false_only_counts() {
        let mut e = exported("off");
        let out = e.export(&table(AFTER), false, None, Fail::No);
        assert!(out.moved.is_empty() && !out.saved && out.errors.is_empty());
        assert_eq!(e.starts("RecWindow@c2#1"), vec![2.5]);
        assert_eq!(e.backups(), 0);
        assert_eq!(out.warn.len(), 1);
        assert!(out.warn[0].contains("shift_media: false") && out.warn[0].contains("1 本"));
    }

    #[test]
    fn missing_or_broken_old_table_warns() {
        let mut e = Ep::new("missing");
        e.add("RecWindow@c2#1", &[("a", 2.5)]);
        let out = e.export(&table(AFTER), true, None, Fail::No);
        assert!(out.moved.is_empty() && !out.saved);
        assert!(out.warn.len() == 1 && out.warn[0].contains("が無いので"), "{:?}", out.warn);
        std::fs::write(e.dir.join("files/script_cues.json"), "{こわれた").unwrap();
        let out = e.export(&table(BEFORE), true, None, Fail::No);
        assert!(out.moved.is_empty() && !out.saved);
        assert!(out.warn.len() == 1 && out.warn[0].contains("読めないので"), "{:?}", out.warn);
        // 読めなかった表は写しを残す
        let copies = std::fs::read_dir(e.dir.join("files")).unwrap().filter_map(|f| f.ok())
            .filter(|f| f.file_name().to_string_lossy().starts_with("script_cues_")).count();
        assert_eq!(copies, 1);
        // 素材が 1 つも無ければ何も言わない
        e.project.doc.nests.clear();
        std::fs::remove_file(e.dir.join("files/script_cues.json")).unwrap();
        assert!(e.export(&table(AFTER), true, None, Fail::No).warn.is_empty());
    }

    #[test]
    fn save_failure_is_reported() {
        let mut e = exported("fail");
        let out = e.export(&table(AFTER), true, None, Fail::Project);
        assert!(out.moved.is_empty() && out.warn.is_empty());
        assert_eq!(out.errors.len(), 1);
        assert!(out.errors[0].starts_with("録画を動かせませんでした") && out.errors[0].contains("次の書き出しでは動きません"), "{}", out.errors[0]);
        assert_eq!(e.starts("RecWindow@c2#1"), vec![2.5]);
    }

    /// project.json を保存した後の失敗では、録画は動いている
    #[test]
    fn overrides_failure_after_save_still_reports_the_move() {
        let mut e = exported("ovfail");
        let out = e.export(&table(AFTER), true, None, Fail::Overrides);
        assert_eq!(out.moved.len(), 1);
        assert_eq!(out.errors.len(), 1);
        assert!(out.errors[0].starts_with("演出の調整を保存できませんでした"), "{}", out.errors[0]);
    }

    /// srt を書けないときは表を戻す（次の書き出しで録画を動かせるように）
    #[test]
    fn srt_failure_restores_the_table() {
        let mut e = exported("srtfail");
        let files = e.dir.join("files");
        let before = std::fs::read(files.join("script_cues.json")).unwrap();
        std::fs::remove_file(files.join("script.srt")).unwrap();
        std::fs::create_dir(files.join("script.srt")).unwrap();
        assert!(write_tables(&files, &table(AFTER), "x", &mut vec![]).is_err());
        assert_eq!(std::fs::read(files.join("script_cues.json")).unwrap(), before);
        std::fs::remove_dir(files.join("script.srt")).unwrap();
        assert_eq!(e.export(&table(AFTER), true, None, Fail::No).moved.len(), 1);
    }
}
