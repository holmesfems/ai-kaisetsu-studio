# 台本の初稿を自動で採用・声を付け・監査して直す（案）

調べた日: 2026-12-05 / main: d1d3b15
レビュー: 2026-12-05 Gemini（gemini-4-neon-high）の 10 件をコードでたどり、すべて当たっていたので反映した（末尾の 9.）

目的: Claude が出す台本の初稿の精度を上げる。今は「案を出す → ユーザーが 1 件ずつ採用 → 画面で音声を一括作成 → 聞いて気づく」で、
声まで付いた状態を Claude 自身が見られない。案の採用・声の作成・監査・直しを Claude が回せるようにし、ユーザーには直し済みの初稿を渡す。

## 1. 流れ

```
Claude: script_propose(auto: true)  ── すぐ採用（戻す手段つき）
            │
アプリ:    変わった行の声を裏で作る（声の作成の仕事）
            │
Claude: voice_synth（待つ）→ script_audit（監査。全行の読み＋指摘）
            │  見つけた所
            ├─ セリフ … script_propose(auto: true)
            ├─ アクセント・区切り … voice_fix（_voice.json）
            └─ 読み … voice_fix（辞書 voice_dict.json）
            │
アプリ:    読み直してから、直しで声が古くなった行（辞書なら効く行全部）を作り直す → もう一度監査（最大 3 回）
            │
Claude: reply で、自動で入れた直しの一覧と戻し方を知らせる。直せなかった所は印・質問として残す
```

## 2. 決めたこと（2026-12-05 ユーザー）

| 問い | 決めたこと |
|---|---|
| 自動採用の単位 | **Claude が案ごとに指定**（`script_propose` の `auto: true`）。画面の切り替えは作らない |
| 声の自動作成 | **MCP ツール（voice_synth）＋自動**。自動採用・自動の直しで変わった行は、アプリが裏で作る |
| 監査で見るもの | **解析の警告・長さと字幕・内容のチェック**。読み違いは VoiSona の解析結果で見る（下の 4.） |
| 監査の直し | **全部自動**（セリフ・アクセント・辞書とも、確認画面を通さずに入れる。どれにも戻す手段を付ける） |

## 3. 今の仕組み（原因に当たる所）

- 推敲案は `POST /api/script/propose`（`src-tauri/src/app/api.rs:205`）で `proposals` に足すだけ。採用は画面から
  `resolve_proposal`（`src-tauri/src/core/proposals.rs:9`）。`script_apply`（`api.rs:225`）は案を足してすぐ採用するが、
  「直接直して」と言われたときだけの決まりで、**採用した案を戻す手段が無い**
- 案の食い違いの検出（`expect`）は文だけ（`src-tauri/src/script/ops.rs:145`）。メモ・話者・ブロックの中身の変化は見ない
- 声は画面の `synthAll`（`ui/src/state/voice.ts:40`）が 1 行ずつ `voice_synth` を呼ぶ。**Rust に一括作成の仕事が無く、MCP から声を作れない**。
  `Core::synth_line`（`src-tauri/src/core/voice.rs:334`）は回の世代（`vstate.gen`）を見ずに解析へ入れる
- 声の中継は 1 本の糸の `HTTPServer`（`voice/voice_server.py:507`）。合成のあいだ ping・lookup も待たされる
- 解析結果（読み・高低・句の区切り）は `Analysis.analyzed_text`（VoiSona の XML）にあり、⚠ の判定は `voice/voice_report.py` の中だけ。
  VOICEVOX は `unread` も `analyzed_text` も常に空（`voice/voicevox_tts.py:94`）
- アクセント・辞書を書き込む道は `voice/voice_review.py apply --write`（確認画面の result.json が前提）だけ。辞書は中継に HTTP で書く
  （`voice_review.py:240`）。行の今の解析は `(話者, 文)` だけで引く「一番新しいキャッシュ」に頼る（`voice_review.py:94`）
- 外から書いた `_voice.json`・辞書を Core が読み直すのは、ファイルの見張りの 450ms 待ちの後（`src-tauri/src/core/watch.rs:77`）
- 画面の Claude パネルは、保留の無い案を「処理済みの推敲案」に畳む（`ui/src/components/ClaudePanel.tsx:350`）

## 4. 読み違いは解析結果で保証できるか

- **読み（どのカナで読むか）は保証できる**。VoiSona は解析結果（`analyzed_text`）どおりに読むので、単語ごとの読みを見れば
  「他＝タ」「一見＝イチゲン」のような間違いは声を聞かずに分かる。ただし読み違いは高低も長さも正常なので**機械の警告には出ない**。
  だから監査は**全行の読みを Claude に渡し**、Claude が文と読みを突き合わせる（5.3）
- **高低・区切りの崩れ**（句の中で 2 回上がる・下がった後に助詞が高い・細切れ）は解析結果の `hl`・句の区切りに出るので、
  `accent_rules.md` の決まりで機械的に拾える
- **解析に出ない違和感**（ある音だけ伸びる・変な間）は**音素の長さ（`phoneme_durations`）の外れ値**で拾う。それでも残るものは
  聞かないと分からないので、監査では「聞いて確かめてほしい行」として残す
- **VOICEVOX の回は長さと字幕だけ**を見る（読み・高低・読めない言葉は今のエンジンの返りに無い）。速さは台本の文のカナの数で概算する

## 5. 直し方

### 5.1 推敲案の自動採用と、戻す（Rust）

- `ProposeReq`（`crates/ak-proto/src/http.rs:103`）に `auto: bool`（既定 false）。true なら足してすぐ `resolve_proposal(pid, None, true)`
- 戻すのは「逆の推敲案」ではなく、**採用の前後の写し**で行う。案に次を持たせる（`agent.rs` の `Proposal`。`proposals.json` に残るので再起動後も戻せる）:
  - `auto: bool`、`reverted: bool`（2 回戻さない）
  - `undo: Option<UndoRecord>`。採用の直前と直後の台本を比べて、変わった**行ごと**に `{line_id, before: Option<行>, after: Option<行>, before_pos}`、
    **ブロックごと**に `{block_file, before: Option<見出し・メモ・行の id の並び>, after: …}` を記録する。行は id・話者・文・メモ・開始秒をまるごと
  - ブロックは id ではなく**保存後のファイル名**で指す（id は開き直すと振り直される）。記録は保存の後に作る
- `revert_proposal(pid)`（画面のコマンドと HTTP `POST /api/script/revert`）:
  - 行・ブロックの**今の値が `after` とまったく同じ**ものだけ `before` に戻す（話者・メモ・ブロックの中身も比べる）。違えば戻さず「戻せませんでした（その後に直されています）」として返す。黙って上書きしない
  - 消した行は**元の id のまま**元の位置（`before_pos` の前の行の後ろ。その行も無ければブロックの頭）へ戻す。id が同じなのでアクセントの手直しも効き続ける
  - 一度戻したら `reverted = true`。2 回目は「もう戻してあります」
- 画面: Claude パネルの上に「自動で採用した案」の欄を作り、**戻していない自動採用の案は畳まずに出す**（新しい順・最近 10 件）。各案に「戻す」ボタン
- 届いたときの通知は「Claude の推敲案「…」を自動で採用しました（n 件）」
- 履歴（`edit_log.jsonl`）の source に `claude_auto` を足す（初稿のあとユーザーがどれだけ直したかを、あとで数えられるように）
- 自動採用で変わった行は、声の作成の仕事に入れる（5.2）

### 5.2 声の作成の仕事（Rust に寄せる）

- 声の中継を `ThreadingHTTPServer` にし、エンジンを呼ぶ所（合成・解析）だけ錠で 1 本にする。ping・辞書の読み書き・lookup はキャッシュを読むだけなので錠の外
- `Core` に声の作成の仕事（1 本ずつ）を作る。中身は今の `analysis::synth`。仕事の状態は `idle / running / stopped(理由)`
  - 待ち行列は優先度つき: ①画面での 1 行の試聴（台本の保存前の写しで作る今の `synthLine`）②再生位置の先の行 ③一括・自動。上の物が来たら次の 1 行から割り込む
  - 中止（画面の「中止」・Esc）は今作っている行が終わったところで止まる。話者の声の変更による作り直しは、その話者の待ちを差し替える
  - 解析へ入れる前に回の世代とエンジンを確かめ、違えば捨てる（今の `synth_line` にも足す）
  - 連続の失敗で止める（今の `MAX_FAILS_IN_ROW` = 2）と `stopped("声のエンジンのエラーが続いたため: …")`。止まった理由は画面に出す
- 画面の「音声を一括作成」・再生しながらの作成・試聴は、この仕事を呼ぶ形に寄せる。進み具合は `synth_progress` で配る
- MCP `voice_synth`: `lines`（通し番号か id。省くと今の調整で声の無い行全部）・`wait`（秒、既定 120）。
  返り: `state`（`done` / `running` / `stopped`）・`reason`・行ごとの `n`・`id`・`duration`・`unread`・`error`・残りの数 `pending`。
  `running` ならもう一度呼んで待つ。**`stopped` なら呼び直さず、理由をユーザーに知らせる**（MCP の説明にも書く）

### 5.3 監査 `script_audit`（MCP）

声の中継に `POST /api/audit` を足し、`voice_report.py` の ⚠ の判定を関数に分けて使う。Rust は長さ・字幕を足して返す。

- **既定で全行**を返す。読みは 1 行 1 つの短い形にして、指摘の無い行は `n`・`reading`・`memo` だけ（読み違いと内容のチェックは全行を見ないと見つからない）
- `only_flagged: true` で指摘のある行だけ（直した後の確かめ用）

| 項目 | 中身 |
|---|---|
| `reading` | 解析の読みと高低（`ア［ーク］ナイツ／ノ` の形）。VoiSona のみ |
| `unread` | 読めなかった言葉。VoiSona のみ |
| `accent` | 句の中で 2 回上がる・下がった後に高い・全部低い句・1 拍目と 2 拍目が同じ高さ。VoiSona のみ |
| `stretch` | 音素の長さの外れ値。`sil`・`pau` を除き、**子音と母音を分けて**それぞれの中央値の 3 倍以上。句の中の不自然な間は、`analyzed_text` の句読点の位置と `pau` を突き合わせ、句読点の無い所の `pau`。VoiSona のみ |
| `length` | 長さ（秒）・速さ（モーラ／秒。VOICEVOX は台本の文のカナで概算）。長すぎる行（既定 12 秒）・速すぎ／遅すぎ |
| `subs` | 字幕のはみ出し・行数（`subs_read` と同じ測り方） |
| `memo` | 行のメモ（内容のチェックで見る） |
| `stale` | 声がまだ今の文・今の辞書で作られていない（先に voice_synth） |

内容のチェック（数字・事実・掛け合いの自然さ・メモとの食い違い）は機械では見ない。Claude が script_read・データのスキルで見る（スキルに書く）。

### 5.4 自動の直し `voice_fix`（MCP）

- 引数は `voice_review.py` の draft.json と同じ形（`dict`・`lines[].ops`）。確認画面を通さずに書き込む
- 中継に `POST /api/fix` を足す。中継は辞書の持ち主なので、**中で自分へ HTTP を投げず**、`voicecommon` の読み書きを直接使う
  （`voice_review.py` の書き込みの処理は関数に分け、CLI からは今どおり中継へ、中継の中からは直接、の両方で使う）
- **VOICEVOX の回は `lines[].ops` を断る**（「VOICEVOX ではアクセントの手直しは使えません」）。辞書は読みだけ効くので受ける
- 行の ops は、その行の解析が**今の辞書・話者の声で作ったもの（キャッシュの鍵がまったく同じ）**のときだけ当てる。
  一番新しいキャッシュでの代用はしない。古ければその行の ops は断り「先に voice_synth」と返す
  （読みを変える辞書を入れた直後の行も、解析し直すまで古いので、同じ仕組みで断られる）
- 戻せるように、回の `studio/auto_fix_log.json` に 1 回の `voice_fix` ごとに記録する:
  - 辞書: 項目ごとに `{surface, before: Option<項目>, after: 項目}`（上書きした前の項目も残す。辞書は**すべての回に効く** `%LOCALAPPDATA%\ak-studio\voice_dict.json`）
  - 行の手直し: 行ごとに `{line_id, before: Option<_voice.json の値>, after: 値}`
  - 戻すときは**今の値が `after` と同じものだけ** `before` に戻す（`before` が無ければ消す）。違うものは「戻せませんでした」と返す
- 戻す入口: HTTP `POST /api/voice/fix/revert`・画面のコマンド。画面は 5.1 の「自動で採用した案」の欄に、声の直しも同じ形で並べる（「戻す」ボタン）
- 書いた後の声の作り直し（見張りの 450ms を待たない）:
  - `/api/fix` の返りを受けた Rust が、その場で台本（`_voice.json`）と辞書を読み直す（`ScriptStore::reload`・`reload_voice_dict`）
  - そのあと**今の調整で声の無い行を全部**仕事に入れる（辞書を変えると、書いた行の外の行も古くなるため）
- 履歴の source は `claude_auto`。返りに「辞書はほかの回にも効きます」と出す

### 5.5 Claude の手順（スキル・MCP の instructions）

- MCP の instructions の台本の段: 「初稿・大きな書き直しは `auto: true` で出し、voice_synth → script_audit（全行）→ 直す、を最大 3 回。
  voice_synth が stopped なら回さずに知らせる。終わったら reply で自動で入れた直しの一覧と戻し方を知らせる。迷った所は auto にせず、普通の推敲案か印で聞く」
- `voisona-accent` スキル: 自動の直し（voice_fix）の節を足す。確認画面の流れは、ユーザーが頼んだときの道として残す
- 非公開の `ak-studio-planner`・`arknights-risei-planner`: 初稿の段に上の手順と、内容のチェックの観点を足す（fx-private 側の別 PR）

## 6. テスト

- Rust: 戻す（種類ごとに採用して戻すと元の台本に戻る・消した行が元の id で戻る・その後にメモや話者やブロックの中身を直した所は戻せなかった物に入る・
  2 回戻せない・保存して開き直した後でも戻せる）、`auto: true` で採用・履歴の source、
  声の作成の仕事（重ねて頼んでも 1 本・優先度の割り込み・中止・連続の失敗で stopped・回を切り替えたら前の回の解析を入れない）、
  `script_audit` の長さ・字幕・既定で全行、`voice_fix` の後に読み直してから作り直す
- Python: 中継の並行（合成中に ping が返る）、`/api/audit` の判定（2 回上がる・下がった後に高い・全部低い・伸びは sil/pau を除き子音母音を分ける・句読点の無い pau）、
  `/api/fix`（自分へ HTTP を投げない・古い解析の行の ops を断る・VOICEVOX で ops を断る・辞書の上書きの前の項目を記録する）、戻す（今の値が after と違えば戻さない）
- MCP: `script_propose` の `auto`、`voice_synth`・`script_audit`・`voice_fix` の引数の見本（`mcp/src/main.rs` の既存の検査に足す）
- JS: Claude パネルの「自動で採用した案」の欄と「戻す」、synthAll が Rust の仕事の進み具合・止まった理由を出す

## 7. 確かめ方

回の写しで（実際の回は書き換えない）:
1. Claude に初稿を頼み、`auto: true` の案がすぐ台本に入り、Claude パネルの上に畳まれずに出て、声が裏で作られること。作っている間も再生・試聴ができること
2. `script_audit` が全行の読みと、高低の崩れ・長すぎる行・字幕のはみ出しを返し、Claude が直して作り直すこと
3. 「戻す」で案が戻り、途中でユーザーが直した行は「戻せませんでした」と出ること。アプリを開き直した後でも戻せること
4. 自動の辞書・行の手直しが `auto_fix_log.json` に残り、戻すと上書き前の辞書の項目に戻ること
5. 声のエンジンを止めた状態で voice_synth が stopped と理由を返し、Claude が呼び続けないこと

## 8. 分け方（実装の順）

1. 声の中継の並行化と、声の作成の仕事を Rust へ（5.2。画面の synthAll・試聴・再生しながらの作成も寄せる）＋ MCP `voice_synth`
2. 自動採用と戻す（5.1）
3. 監査（5.3）
4. 自動の直しと戻す（5.4）＋ instructions・スキル（5.5）

それぞれ 1 本の PR。1 が無いと 2〜4 の声の作り直しができないので、1 を先に。

## 9. レビューで直した所（Gemini、2026-12-05）

| # | 指摘 | 確かめた所 | 直し |
|---|---|---|---|
| 1 | 逆の推敲案で戻すと、メモ・話者・ブロックの変化を見ずに上書きし、消した行は id が変わり、開き直すとブロックの id がずれ、2 回戻せる | `ops.rs:145`（expect は文だけ） | 前後の写しで戻す・ブロックはファイル名・元の id で戻す・`reverted`（5.1） |
| 2 | 中継が 1 本の糸なので、中で自分の辞書 API を呼ぶと詰まる。合成中は ping も詰まる | `voice_server.py:507`・`voice_review.py:240` | `ThreadingHTTPServer`＋エンジンだけ錠・`/api/fix` は直接読み書き（5.2・5.4） |
| 3 | 書いた直後に作ると、見張りの 450ms 前の古い手直し・辞書で作る。辞書の影響を受ける他の行が漏れる | `watch.rs:77` | その場で読み直してから、声の無い行を全部入れる（5.4） |
| 4 | 監査が指摘のある行だけだと、読み違い（警告に出ない）が素通りする | — | 既定で全行の読み（5.3） |
| 5 | 行の手直しの戻しが無い・辞書の戻しで上書き前の項目が消える・入口が無い・辞書の場所の書き間違い | `voice_review.py:207`・`settings/mod.rs:140` | before/after の記録・入口・場所を `ak-studio` に（5.4） |
| 6 | VOICEVOX は `unread` を返さない | `voicevox_tts.py:94` | VOICEVOX は長さと字幕だけ（4.・5.3） |
| 7 | 自動採用の案は処理済みに畳まれ、「戻す」が見えない | `ClaudePanel.tsx:350` | 畳まない欄を作る（5.1） |
| 8 | 一番新しいキャッシュで代用すると、古い読みの XML を _voice.json に固定する。VOICEVOX の ops の扱いが無い | `voice_review.py:94` | 鍵がまったく同じ解析のときだけ当てる・VOICEVOX は断る（5.4） |
| 9 | 打ち切りと pending の区別が無いと Claude が呼び続ける。試聴・再生・中止・話者の作り直し・回の切り替えの扱いが無い | `synthall.ts:6`・`core/voice.rs:334` | 状態 `stopped`・優先度・中止・世代の確かめ（5.2） |
| 10 | 伸びの判定を全音素の中央値で取ると sil・pau・母音で誤検知。句の中の pau は XML が要る | `voisona_presets.json` | sil/pau を除き子音母音を分ける・句読点と突き合わせる（5.3） |
