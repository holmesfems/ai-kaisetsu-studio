# 行ごとの「前の間」（gap_before）と MCP の gaps_set、録画の追従

issue の番号は無い（2026-12-24 の依頼）。PR は 2 つ: ①前の間・gaps_set・画面（`feat/gap-before`）②録画の追従（`feat/nest-follow`）。

## 困っていること・原因

- 「この行の前だけ 6 秒空ける」ができない。並べ方（`src-tauri/src/voice/layout.rs` の `layout`）の間隔は、全体の `gap`・`block_gap` の 2 つだけ
- Claude（MCP）から間隔を変える道具が無い
- 声の長さや間が変わっても、`project.json` の `nests` の素材は絶対秒（`MediaClip.start`）のまま動かない
- 不具合（再現済み）: `ui/src/logic/voice.ts` の `moveLineTo` は `start` が書いてある行だけから置き場所を探すので、
  `start` が全行空の台本で 4 行目を 9.5 秒へドラッグすると、台本の先頭へ移る

## 決めたこと（ユーザーに確認済み）

- `start` がある行では `start` を優先する（前の間は残すが効かない。画面と道具の返りで知らせる）
- 「詰め直す」は、`start` を書く代わりに**消す**。押した直後の並びは今と同じで、その後は間・声の長さに合わせて並び直す
- `start` の無い行のドラッグは、今と同じくその行に `start` を書く
- 録画は `export talk` のときに自動で動かす。`shift_media: false` で止められる

## ① 前の間

### 形式

- `Line.gap_before: Option<f64>`（秒。0 以上）。YAML のキーの順は `id, sp, start, gap_before, text, memo`。無ければ書かない。小数 3 桁まで（`start` と同じ書き方）
- 読むのは `start` と同じ（数か、数として読める文字列）。負・有限でない値は、並べるときに「無い」として扱う（ファイルの値は残す）
- JSON・TS では省略できる項目（`gap_before?: number`）
- `voice/akscript.py` の `read_blocks` も `gap_before` を返す
- 声の鍵（`vkey`）・署名（`sig`）・手直しには入れない。値を変えても、行の id・声・手直しはそのまま

### 並べ方（`layout`）

- 行の前の間 = `gap_before` があればその値、無ければ今までどおり（最初の行 0、ブロックの頭 `block_gap`、ほかは `gap`）
- 最初の読み上げる行に書けば、その秒から始まる
- `start` がある行には足さない（重なったときの押し出しも今までどおり、間隔なし）。順番の食い違いを詰め直す区間では、前の間を使う

### MCP `gaps_set`（`POST /api/gaps/set`）

- 引数: `items: [{line, gap}]`（line は通し番号か id、gap は秒か null。null で既定に戻す）・`gap`・`block_gap`（全体。秒）・`reason`。`items`・`gap`・`block_gap` のどれかは要る
- 全部を確かめてから書く。次は断って**何も書かない**（理由に何件目かを入れる）: 行が無い／読み上げない行／同じ行が 2 回／gap が無い・数でない・負・有限でない／全体の間隔が null・数でない・負
- 書くのは、`gap`・`block_gap`（`gaps_inferred` も true）→ 台本の順。台本の保存に失敗したら間隔を戻す。並べ直しは最後に 1 回
- 今と同じ値だけなら書かない（知らせも出さない）
- 画面の知らせ「Claude が行の間を直しました（N 行・全体の間隔）（理由）」。`doc`・`script` のイベントで届くので「Claude の変更を戻す」（Ctrl+Alt+Z）で戻せる
- 返り:
  - `lines[]`: `n, id, sp, text, gap_before, gap_actual, start_before, start_after`、`start` があって効かない行は `fixed_start: true`
  - `total: {before, after, delta}`、`gap`・`block_gap`: `{before, after}`
  - `cues`: `files/script_cues.json` との食い違い `{ok, max, off, lines, cues, first: {cue, n, delta}}`。無ければ null。食い違っていれば `note` に「export talk を書き出すと演出が新しい時刻を読む」
  - `warnings[]`（`start` があって効かない行など）
- cue との突き合わせは画面の `cueDrift` と同じ決まり（開始の順に i 番目どうし・0.05 秒）。Rust に関数を置き、見本 `ui_rules.json` で画面と縛る

### script_read

- 行に `gap_before`（書いてあるときだけ）・`gap_actual`（前の読み上げる行の終わりからの秒。最初の行は開始秒。読み上げない行には無い）
- 全体に `gap`・`block_gap`

### 画面

- 台本タブの行の下（`.meta`）に「前の間」の数の欄。空なら既定（placeholder に既定の秒）、書いてあれば目立たせる。空にすると既定に戻る。負は 0 にする
- `start` がある行では、欄を使えなくして「開始秒が固定されているので効きません。「詰め直す」で固定を外せます」と title に出す。前の間が書いてあるのに効いていないことも見て分かるようにする
- 「詰め直す」は全部の行の `start` を消す（消すものが無ければ、その旨を知らせるだけ）。title も直す
- ほかの回から取り込むとき、`start` は今までどおり消し、`gap_before` は写す
- `moveLineTo` は、画面に出ている並び（`layout` の開始）で置き場所を探す。前後の順番が変わらないドラッグでは、行をブロックの間で動かさない

### テスト

- `layout`: 指定なしは今と同じ／1 行の指定で、その行から後ろだけ同じ秒数ずれる／声の長さが変わっても間が保たれる／ブロックの頭（`block_gap` の代わり）／最初の行／`start` がある行（効かない・後ろの行の扱い）／0 秒／負・NaN は無い扱い
- YAML: 値が残る・指定の無い行には書かない・キーの順・引用符つきの数も読む。`akscript.py` の selftest
- `gaps_set`: 不正な items（種類ごと）で台本も間隔も変わらない／null で消える／全体だけ／手直しと声の鍵が変わらない
- 画面: `moveLineTo`（`start` が全行空・ブロックの頭・混在）、詰め直す、取り込み、cueDrift の見本
- MCP: 道具の一覧・引数・INSTRUCTIONS

## ② 録画の追従（export talk）

- 動かす時点は `export_talk`（`src-tauri/src/export/talk.rs`）の、cue の表を書いた後だけ。書く前の `files/script_cues.json`（古い表）と新しい表の差で動かす。
  表が置き換わるときに 1 回だけ動くので、同じ並びで書き出し直しても二重に動かない。`gaps_set`・声の作成では動かさない（演出の窓もまだ古い所にある）
- 動かすのは `nests` の素材だけ。立ち絵・BGM・背景などのふつうのトラックは動かさない
- 素材ごとに、始まりが入っている古い cue g（`start <= t + 0.001` の最後。ただし窓のキーの cue より前にはしない）を決め、`新しい表の g の開始 − 古い表の g の開始` だけ動かす。
  文・数が変わったときは、キーの付け替えと同じ対応表（`rekey::cue_map`）で新しい番号を引く。対応する cue が無ければ窓のキーの cue、それも無ければ動かさずに警告
- cue の対応は、古い表と新しい表の `[speaker] text` の並びから引く（script.srt ではなく表どうし）。窓のキーは付け替え前の番号で読む。
  付け替えで削除するキーの録画は動かさない（録画ごと消える）。計算は `src-tauri/src/export/follow.rs` の純粋な関数
- キーの付け替え（`Rekey`）と同じ鍵・同じ保存（`update_doc_and_overrides` 1 回）の中でする。付け替えが要らず時刻だけ変わったときも動く。
  書く前に project.json の控えを 1 つ残す。動かすものが無ければ保存も控えもしない
- 長さ・使う所（src_in）は変えない。秒は ms に丸め、0.0005 秒未満の差は動かさない。0 秒より前になるときは 0 で止めて警告。
  切り替え（transitions）でつながった 2 つが違う秒数だけ動くときは警告に出す
- 古い表が無い・読めないときは動かさずに警告（nests の素材が 1 つも無ければ何も出さない）。読めない表は `script_cues_<日時>.json` に写しを残す
- 表を書いた後で失敗すると次の書き出しで動かせないので、行のメモ（script_memo.json）は表より先に書き、script.srt を書けなければ表を戻す
- project.json を保存できなければ errors に「録画を動かせませんでした」と、次の書き出しでは動かないことを出す。
  保存した後（studio_overrides.json）の失敗では、録画は動いているのでそのことを返す
- `ExportReq.shift_media`（省くと true。talk だけで使う）。先に手で動かした回は false（動くはずの本数を warnings に出す）。画面の書き出しは常に true
- 返り: `media_shift: {moved, clips: [{key, clip_id, cue, from, to}]}`（key は付け替え後、cue は新しい番号）と `warnings`
- テスト: 間を足した・声が短くなった・行を足した／消した・2 回続けて書き出しても動かない・1 つの窓の素材が別々の cue・窓の cue より前に始まる素材・
  `shift_media: false`・古い表が無い／壊れている・切り替えの食い違い・キーの付け替えと同時・保存の失敗・引数の既定

## 確かめ方

18 ブロック・113 行（`start` は全行なし、間隔は両方 0.3）の回の写しで。16・46・66・80・95・109 行目の前を 1.5 秒、102 行目の前を 6 秒にする（全体は +13.2 秒ではなく、既定 0.3 秒との差の合計 6×1.2 + 5.7 = 12.9 秒のびる）。
