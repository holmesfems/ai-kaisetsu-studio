# CLAUDE.md

AK Studio — 解説動画の台本・声・演出（fxkit / Python）・合成の編集アプリ。Tauri v2（Rust）＋ React。
構成と状態の持ち主は [docs/architecture.md](docs/architecture.md)、操作は [docs/usage.md](docs/usage.md)、台本の書式は [docs/script-format.md](docs/script-format.md)。
非公開の kit（`fx-private/`）があるときは、まず `fx-private/README.md` を読む。

## コマンド

```
npm run tauri dev                         # 開発
npm run tauri build -- --no-bundle        # リリース → target\release\ak-studio.exe
npm run test:all                          # 全部（npm test → npm run test:py → cargo test）
node --test --test-name-pattern "名前" ui/test/merge.test.ts   # JS を絞る
cargo test -p ak-studio rekey::           # Rust をモジュールで絞る
python tools/test_py.py fxkit             # Python をフォルダで絞る
```

Python の準備は `python -m pip install -e fxkit --config-settings editable_mode=compat`（compat が要る）。

## コードを書くときの判断

- 画面のロジックはコンポーネントではなく `ui/src/logic/*.ts` の純粋な関数に置き、`ui/test/` にテストを足す
- `engine/`・`voice/`・`fxkit/` の Python は Rust に埋め込まれる。直したら Rust を作り直さないとアプリには反映されない
- Rust の型（`#[derive(TS)]`）を変えたら `cargo test -p ak-studio -p ak-proto` で `ui/src/gen/` を作り直し、生成物もコミットする
- 台本の自動保存（`ui/src/logic/history.ts` など）は、Claude・外のエディタの変更を黙って消さない作りにする
- 失敗を黙らない: ワーカー・ffmpeg・声のエンジン・HTTP API の失敗は画面に出す。書き出しで飛ばしたものは警告に出す
- 読めないファイルを既定値で上書きしない。退避して知らせる
- 編集対象の回のフォルダはリポジトリの外。確かめるのは回の写しで、実際の回は書き換えない
- Claude のデスクトップアプリの中から見る `%LOCALAPPDATA%` は写しと重なって見える。そこに新しいファイルは作らない

## 作業の流れ（issue・機能の追加）

1. 調べて `docs/spec/issues-<番号>.md` に「原因（`ファイル:行`）・直し方・テスト・確かめ方」を書く。決めることはユーザーに聞いて仕様に残す。小さな直し（1〜2 ファイル・原因が明らか）は省いてよい
2. 実装は `feat/…`・`fix/<issue>-…` のブランチで Sonnet のサブエージェントに 1 issue ずつ任せ、差分を自分で読む
3. マージの前に手元で `npm run test:all`（CI には kit が無い）
4. GUI で確かめる（許可済み。手順は [docs/dev-gui-check.md](docs/dev-gui-check.md)）
5. `/code-review` などでレビューし、直した分は「〜（レビュー）」のコミットに
6. 3〜5 が通れば PR を作り `gh pr merge --merge` してよい。通らない・聞くことが残るならマージせず理由を伝える
7. マージの後は main を pull してビルドし、`tools/install_shortcut.ps1` でショートカットの exe を新しくする。MCP・Mod を変えたらそれも作り直す・入れ直す

## 書き方

- コメント・コミットメッセージ・UI の文言は日本語
- UI: ボタンは動詞で短く、ラベルは名詞、説明・通知はです・ます体、エラーは「〜できませんでした: 理由」。台本・cue・トーク・演出などの制作用語は言い換えない
