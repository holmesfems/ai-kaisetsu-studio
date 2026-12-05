//! 「ファイルの保存は crate::settings::write_atomic（一時ファイル → rename）」の決まりを、ソースの走査で縛るテスト。
//! 非テストのコード（各ファイルの最初の `#[cfg(test)]` より前）に生の fs::write / File::create があれば落ちる。

use std::path::{Path, PathBuf};

/// 生の書き込みを残してよい場所（ファイル相対パス, 理由）。利用者のデータを上書きしうる保存はここに足さず write_atomic にする
const ALLOWED: &[(&str, &str)] = &[
    ("settings/tools.rs", "write_atomic の実装そのもの（一時ファイルへの書き込み）"),
    ("export/subs.rs", "書き出しの成果物の .srt。壊れても書き出しをやり直せば済む"),
    ("export/talk.rs", "script.srt の控え（日時つきの新しい名前）と、声の書き出し用の一時フォルダの中の .txt。どちらも既存のデータを上書きしない"),
    ("core/compose.rs", "Claude に見せる確認画像の JPEG（render_still の使い捨て）"),
];

/// テスト専用のファイル（mod ごと #[cfg(test)] で読み込まれる）。この検査自身もここ
const TEST_ONLY: &[&str] = &["app/rules_fixture.rs", "app/atomic_write_check.rs"];

const PATTERNS: &[&str] = &["fs::write(", "File::create("];

fn rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            rs_files(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

/// 生の書き込みの "相対パス:行" を返す（コメント行と、`#[cfg(test)]` の付いた `mod … {` の中は除く）。
/// `#[cfg(test)] mod x;` や match の腕に付いた `#[cfg(test)]` では止めない（その後ろの本番のコードも見る）
fn raw_writes(rel: &str, src: &str) -> Vec<String> {
    let lines: Vec<&str> = src.lines().collect();
    let mut hits = vec![];
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        if line.trim() == "#[cfg(test)]" {
            let next = lines[i + 1..].iter().position(|l| !l.trim().is_empty()).map(|k| i + 1 + k);
            if let Some(j) = next {
                let t = lines[j].trim();
                if (t.starts_with("mod ") || t.starts_with("pub mod ")) && t.contains('{') {
                    // テストの mod の終わりまで、括弧の深さを数えて飛ばす
                    let mut depth = 0i32;
                    let mut k = j;
                    while k < lines.len() {
                        depth += lines[k].matches('{').count() as i32 - lines[k].matches('}').count() as i32;
                        k += 1;
                        if depth <= 0 {
                            break;
                        }
                    }
                    i = k;
                    continue;
                }
            }
            i += 1;
            continue;
        }
        if line.trim_start().starts_with("//") {
            i += 1;
            continue;
        }
        if PATTERNS.iter().any(|p| line.contains(p)) {
            hits.push(format!("{rel}:{}", i + 1));
        }
        i += 1;
    }
    hits
}

#[test]
fn no_raw_file_writes_outside_write_atomic() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = vec![];
    rs_files(&root, &mut files);
    let mut bad = vec![];
    for f in files {
        let rel = f.strip_prefix(&root).unwrap().to_string_lossy().replace('\\', "/");
        if TEST_ONLY.contains(&rel.as_str()) || ALLOWED.iter().any(|(a, _)| *a == rel) {
            continue;
        }
        let src = std::fs::read_to_string(&f).unwrap();
        bad.extend(raw_writes(&rel, &src));
    }
    assert!(
        bad.is_empty(),
        "生の書き込みがあります: {}。crate::settings::write_atomic を使うか、理由を書いて app/atomic_write_check.rs の ALLOWED に足してください",
        bad.join(", ")
    );
}

#[test]
fn raw_writes_ignores_test_mod_and_comments() {
    let src = "fn a() { std::fs::write(p, x); }\n// fs::write(\n#[cfg(test)]\nmod t { fn b() { std::fs::write(p, x); } }\n";
    assert_eq!(raw_writes("x.rs", src), vec!["x.rs:1".to_string()]);
}

#[test]
fn raw_writes_keeps_scanning_after_cfg_test_on_items() {
    // #[cfg(test)] mod x; や match の腕の後ろの本番のコードも見る。テストの mod の後ろも見る
    let src = "#[cfg(test)]
mod embed_table;
fn a() {
    match k {
        #[cfg(test)]
        \"t\" => 1,
        _ => 2,
    };
    std::fs::write(p, x);
}
#[cfg(test)]
mod tests {
    fn b() { std::fs::write(p, x); }
}
fn c() { File::create(p); }
";
    assert_eq!(raw_writes("x.rs", src), vec!["x.rs:9".to_string(), "x.rs:15".to_string()]);
}
