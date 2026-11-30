# issue #41: CI の実行時間を短縮する（無駄な検査・再ビルドの見直し）

調べた日: 2026-11-30（main `994f5e2`）
相談: Claude Code と `agent-bridge` で方針をすり合わせ済み（2026-11-30）

## 原因

直近の CI（`.github/workflows/ci.yml`、ラン `46238617104`・`46097890742`）の実測では、キャッシュヒット時で **約 5 分 50 秒**、キャッシュミス時で **約 19 分** かかっている。内訳とボトルネックは次のとおり:

1. **不要な `staticlib` / `cdylib` の生成とリンク（`src-tauri/Cargo.toml:10`）**
   - `[lib]` に `crate-type = ["staticlib", "cdylib", "rlib"]` が残っている（Tauri v2 のモバイル向けテンプレート由来）。
   - このアプリは Windows デスクトップ専用（`src-tauri/src/main.rs:5` から `ak_studio_lib::run()` を呼ぶだけ、`src-tauri/src/lib.rs:233` は `#[cfg_attr(mobile, ...)]`）で、`rlib` だけで足りる。
   - 現状はビルドのたびに約 1.03 GB の `ak_studio_lib.lib` と `ak_studio_lib.dll`・`ak_studio_lib.pdb`（約 115 MB）を生成・リンクしている。
2. **CI の Rust テストでデバッグ情報（PDB）と不要ターゲットを毎回リンク（`.github/workflows/ci.yml:67`、`package.json:12`）**
   - `cargo test -p ak-studio -p ak-studio-mcp -p ak-proto` の所要時間 **3 分 50 秒** のうち、テスト実行自体は **5.8 秒** で、残り **約 3 分 44 秒** がコンパイル・リンク時間。
   - `test` プロファイルは `dev` のデバッグ情報（Windows MSVC の PDB、本体だけで約 224 MB）を引き継ぎ、`ak-studio` のバイナリ（テスト 0 件）や Doc-tests（0 件）まで毎回ビルド・リンクしている。
3. **1 つの `windows-latest` ジョブで JS・Python・Rust を直列実行（`.github/workflows/ci.yml:16-67`）**
   - UI・ドキュメント・Claude Mod だけの変更でも、毎回 Windows ランナーで Node / Rust / Python / 書体のセットアップ（約 1 分 35 秒）と Rust ビルド（約 3 分 50 秒〜17 分）が全部走る。
4. **Python テストの直列実行（`tools/test_py.py:95-103`）**
   - 22 本のテストを 1 本ずつ別プロセスで直列実行しており、約 19 秒かかっている（うち `voice/test_voice_dict.py` 4.7s・`voice/test_voicevox.py` 4.3s 等）。
   - 全 22 本とも独立したサブプロセス＋ `tempfile` 作成＋空きポート（`port=0`）を使用しており、並列実行しても衝突しない。
5. **不足している軽い検査**
   - `tsc --noEmit -p ui`（画面の型チェック）が CI で一度も回っていない。
   - `ui/src/gen/`（ts-rs の生成物）が Rust の型と合っているかのチェック（`git diff --exit-code ui/src/gen`）が無い。

※ `src-tauri/build.rs` の `AK_BUILD_COMMIT` / `AK_BUILD_UNIX` は画面・ウィンドウタイトルの版表示（`src-tauri/src/build_info.rs`）に必要であり、`Swatinem/rust-cache` は依存クレートのみキャッシュしワークスペースクレートは毎回ビルドするため、今回は触らない。
※ `Cargo.toml` の `[profile.dev] opt-level = 1` / `[profile.dev.package."*"] opt-level = 3` は画像処理テストが遅くならないよう維持する。

## 直し方

### 1. `crate-type` を `["rlib"]` に絞る — `src-tauri/Cargo.toml`

`src-tauri/Cargo.toml:10` の `crate-type = ["staticlib", "cdylib", "rlib"]` を `crate-type = ["rlib"]` に変更する（不要な 1 GB 超の静的ライブラリと DLL の生成を廃止）。

### 2. Python テストの並列実行 — `tools/test_py.py`

- `concurrent.futures.ThreadPoolExecutor` で複数ファイルを並列実行する（既定の並列数は `min(4, os.cpu_count() or 1)`。`-j N` で指定可能、`-j 1` で従来の直列実行）。
- 出力は収集したファイル順に並べて表示し、終了コード・失敗時の末尾 25 行表示・`AK_PUBLIC_TEST` の動作は変えない。

### 3. CI ワークフローのジョブ分離・並列化・パスフィルタ・不足検査追加 — `.github/workflows/ci.yml`

ブランチ保護の必須ステータスチェックは `test`（`required_status_checks.contexts = ["test"]`）なので、個別ジョブを並列実行し、最後に必須チェック名のまとめジョブ `test` を置く構成にする。全ジョブで `if: github.repository == 'holmesfems/ai-kaisetsu-studio'` を維持する。

1. **`changes` ジョブ（`ubuntu-latest`）**
   - ワークフローの権限に `permissions: { contents: read, pull-requests: read }` を明示し、`dorny/paths-filter@v3` が `pull_request` で API から変更ファイル一覧を取得できるようにする（`push` 時は `actions/checkout@v4` を実行）。`workflow_dispatch` 時はすべて `true`。
   - クロス言語のテスト依存を漏らさないフィルタ設計:
     - `js`: `ui/**`, `claude-plugin/**`, `package.json`, `package-lock.json`, `src-tauri/tests/fixtures/**`, `.github/workflows/ci.yml`
     - `python`: `engine/**`, `fxkit/**`, `voice/**`, `tools/test_py.py`, `src-tauri/tests/fixtures/**`, `.github/workflows/ci.yml`
     - `rust`: `Cargo.toml`, `Cargo.lock`, `.cargo/**`, `src-tauri/**`, `crates/**`, `mcp/**`, `ui/src/io/commands.ts`, `ui/src/gen/**`, `engine/akfx_worker.py`, `fxkit/**`, `voice/**`, `.github/workflows/ci.yml`
   - `push: branches: [main]` は `main` 側の `Swatinem/rust-cache` ベースキャッシュ更新と回帰防止のため維持し、パスフィルタと `concurrency` で無駄な実行を抑える。
2. **`js` ジョブ（`ubuntu-latest`）**
   - `needs: changes`、`if: github.repository == 'holmesfems/ai-kaisetsu-studio' && (github.event_name == 'workflow_dispatch' || needs.changes.outputs.js == 'true')`
   - `actions/setup-node@v4`（Node 22、`cache: npm`）→ `npm ci` → `npm test` → `npx tsc --noEmit -p ui`
3. **`python` ジョブ（`windows-latest`）**
   - `needs: changes`、`if: ... && needs.changes.outputs.python == 'true'`
   - `AK_PUBLIC_TEST: "1"` を維持。Node / Rust のセットアップは省く。
   - `setup-python@v5` → `pip install -e fxkit --config-settings editable_mode=compat` + `pyyaml` → 書体導入（無いものだけ）→ `python tools/test_py.py`
4. **`rust` ジョブ（`windows-latest`）**
   - `needs: changes`、`if: ... && needs.changes.outputs.rust == 'true'`
   - `CARGO_PROFILE_DEV_DEBUG: "0"` を設定（PDB 生成・リンクを省略）。Node・書体導入は省く。
   - `dtolnay/rust-toolchain@stable` + `Swatinem/rust-cache@v2`。
   - `render::media::tests` が `ffmpeg`（`PATH` または `imageio-ffmpeg`）を使うため、ランナーに `ffmpeg` が無ければ `setup-python` + `pip install imageio-ffmpeg` で確保する（動画デコードテストが黙ってスキップされないようにする）。
   - テスト実行は 0 件の `ak-studio` bin・Doc-tests を省き、かつ 1 回の呼び出しでフィーチャー統合を共通化するため `--locked` で実行（`ci.yml` に「結合テスト `src-tauri/tests/*.rs` や doc テストを足したら、ここも変える」とコメントを残す。手元の `npm run test:all` は今のまま全部を回す）:
     - `cargo test --locked -p ak-proto -p ak-studio -p ak-studio-mcp --lib --bin ak-studio-mcp`
   - 最後に `git diff --exit-code ui/src/gen` で ts-rs の型生成物に差分が無いことを検証する。
5. **`test` まとめジョブ（`ubuntu-latest`）**
   - `needs: [changes, js, python, rust]`、`if: always() && github.repository == 'holmesfems/ai-kaisetsu-studio'`
   - `changes` が `success` かつ `js` / `python` / `rust` がすべて `success` または `skipped` なら成功、`changes` を含め 1 つでも `failure`・`cancelled` 等があれば失敗（ブランチ保護の必須チェック `test` を満たす）。

## テスト

- `npm run test:all`（手元の kit あり）および `AK_PUBLIC_TEST=1 python tools/test_py.py`（公開側のみ）がすべて通ること
- `tools/test_py.py` の並列実行（既定・`-j 1`）を複数回回して衝突・フレークが無いこと
- `npx tsc --noEmit -p ui` が通ること
- `cargo test --locked --lib -p ak-proto -p ak-studio` と `cargo test --locked --bins -p ak-studio-mcp` で全 653 件（55 + 585 + 13、ignored 6）が実行され、`git diff --exit-code ui/src/gen` が通ること
- `npm run tauri build -- --no-bundle` が通り、`target/release/ak-studio.exe` が作られること（`crate-type = ["rlib"]` の副作用確認）

## 確かめ方

- PR を作成し、GitHub Actions 上で `changes` / `js` / `python` / `rust` / `test` の全ジョブが緑になることを確認する（`ci.yml` を変えているので初回は全ジョブが走る）。
- `js` ジョブを `ubuntu-latest` に移すのは初めてのため、`ui/test/*.test.ts`・`claude-plugin/ak-studio/hooks/*.test.ts`・`tsc --noEmit -p ui` が Linux 環境ですべて通ることを確認する（OS 依存で落ちる場合は `windows-latest` に戻す）。
- 変更前（直近キャッシュヒット時 5 分 50 秒、`cargo test` 3 分 50 秒・`test_py.py` 19 秒）と変更後の各ジョブ所要時間を比較し、PR または issue #41 に実測値を記録する。
- `rust` ジョブのログで `render::media::tests` が skip されずに実行されていること（`ffmpeg` 検出済み）と、`git diff --exit-code ui/src/gen` が通ること、および `test` まとめジョブが `changes` 失敗時にも失敗する条件になっていることを確認する。
