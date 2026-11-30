# issue #42: 録画枠（RecWindow）の動画プレビューをスムーズにする（再生倍率変更・倍速再生時のカクつき改善）

調べた日: 2026-11-30（main `d1225b8`）
ユーザーに聞いた日: 2026-11-30（答えは末尾の「決めたこと」。設計はそれに合わせてある）
相談: Claude Code と `agent-bridge` で方針をすり合わせ済み（2026-11-30）

## 原因

録画枠（RecWindow / ネスト）に動画を入れて再生・特にクリップの再生倍率（「速度 %」）を変更したとき、以下の 5 つのボトルネックが連鎖してプレビューがカクつく:

1. **速度変更のたびに `no_placeholder` 経由で演出キャッシュが全滅（`src-tauri/src/render/cache.rs:199-201`・`src-tauri/src/core/overrides.rs:141, 154-161, 295-305`）**
   - 速度を変えると `setSpeed`（`ui/src/logic/nestcalc.ts:59-65`）が `c.dur` を変え、`set_doc` → `sync_nest_flags` で `nest.covered()` の終端が変わり、`overrides[key].no_placeholder` の配列文字列が変わる。
   - `frame_key`（`render/cache.rs:199-201`）が `o.to_string()` をそのままハッシュしているため、その RecWindow が出ている全コマの演出キャッシュ（`OverlayCache`）が無効化され、速度を 1% 変えるたびに Python ワーカーで演出を再レンダリングしている。
   - 一方、ワーカー側（`engine/akfx_worker.py:608-620, 774`）が `no_placeholder` を使うのは「時刻 `t` が区間に含まれるか（`bool`）」だけ。
2. **`NestMonitor` と `player.ts` の `scale` 食い違いによる `prefetch` キャンセル戦争（`ui/src/components/NestEditor.tsx:289-291`・`ui/src/io/player.ts:101`・`src-tauri/src/lib.rs:118`・`src-tauri/src/core/compose.rs:390, 420-422`）**
   - `NestMonitor` は表示サイズ × DPR から `s = 0.5 / 0.6667 / 1` を選び（高 DPI 環境ではほぼ `1.0`）、`/frame?play=1&s=1` を呼ぶ。
   - 一方 `player.ts` の `play_ready` は 200ms ごとに本体モニターの `scale`（既定 `0.5`）で `prefetch(..., "play")` を呼ぶ。
   - `can_extend_prefetch`（`render/ready.rs:75-78`）は `scale` 不一致で `false` を返すため、同じ `tag = "play"` の先読みジョブが 200ms おきにキャンセル＆再生成を繰り返し、`NestMonitor` が要求する `s = 1.0` の演出キャッシュも当たらない。
3. **倍速再生時の読み飛ばしフレームまで全コマ JPEG エンコード（`src-tauri/src/render/media.rs:288-324`）**
   - `VideoSource::frame_opt(cache=true)` で目標コマ `idx` まで読み飛ばすループで、`cur < idx` の使わない中間フレームまで全コマ `self.remember(cur, &frame)` → `encode_jpeg(f, 90)` を実行している。
   - 60fps 素材を 30fps で 4 倍速再生すると、1 表示コマごとに使わない 7 コマを毎回 JPEG 圧縮し、CPU 負荷とキャッシュ（400 MB）圧迫を引き起こす。
4. **静止中プレビューの 2 重 `/frame` 発火と進行中リクエスト滞留（`ui/src/components/NestEditor.tsx:283-335`・`ui/src/components/Monitor.tsx:298-372`・`ui/src/state/project.ts:68-90`）**
   - `editDoc` は UI の `doc` を即更新し 80ms 後に `set_doc` → `backRev++` するが、`NestMonitor`・`Monitor` の `useEffect` は `doc` と `backRev` の両方で `draw()` を発火するため、1 回目は Rust に反映前の古い値で無駄な `/frame` を叩く。
   - 静止中の `draw()` は前のリクエスト完了を待たずに連続発火するため、速度を左右にドラッグすると後ろ方向シークに伴う ffmpeg 再起動が `VideoSource::dec` の Mutex に何件も滞留する。
5. **再生中のフレーム順序逆転によるコマ戻り（`ui/src/components/NestEditor.tsx:297`・`ui/src/components/Monitor.tsx:311`）**
   - 再生中は `inflight < 2` で 2 リクエスト並行投下しているが、`if (!play && my < seq.current) return;` のため、2 本目が先に描画されたあとで遅い 1 本目が到着すると古いコマで上書きされ、映像が一瞬戻る。

## 直し方

まず上記 1〜5 を実装して実動画で計測する（動画フレームの先読みは、`VideoSource::dec` ロックやクロスフェード用 `MAX_DECODERS = 2` との競合リスクがあるため、1〜5 の実測で不足が残った場合のみ別ステップ・別 PR で検討する）。

### 1. `frame_key` で `no_placeholder` を時刻 `t` の `bool` に畳み込む — `src-tauri/src/render/cache.rs`

- `akfx_worker.py:608-620` の `_no_placeholder(o, t)` に対応する判定 `no_placeholder_at(v: &Value, t: f64) -> Option<bool>` を置く:
  - `Value::Bool(true)` → `Some(true)`、`Value::Bool(false)` / `Value::Null` → `Some(false)`
  - `Value::Array(arr)` で全要素が数値 2 要素 `[a, b]` のとき → `Some(a <= t < b を満たす要素があるか)`
  - それ以外の想定外の形（数値文字列など Python 側と解釈がずれうる形）→ `None`（安全側に倒し、`no_placeholder` を畳まず従来どおり値を丸ごとハッシュする）
- `frame_key`（`:185-204`）で `ov.get(&g.key)` をハッシュする際、`no_placeholder` が `Some(covered)` なら `Value::Object` を clone して `no_placeholder` を `remove` したオブジェクト（`serde_json` は `preserve_order` 未使用のためキー順は決定的）と `covered: bool` をハッシュする（`cached_ranges` も `frame_key` を使うため自動で一致する）。
- これにより、速度変更やトリムで `no_placeholder` の区間端が変わっても、覆われ方（`bool`）が同じコマの演出キャッシュはそのまま維持される。

### 2. `VideoSource::frame_opt` の読み飛ばし軽量化 — `src-tauri/src/render/media.rs`

- 読み始め（`start_next = d.next`）から目標 `idx` までの読み飛ばし幅 `skip = idx - start_next` が大きいとき（`skip > 2`、倍速再生やジャンプ時）は、`cur < idx` の中間フレームに対して `self.remember(...)`（JPEG エンコード）を呼ばない。
  - `skip <= 2`（等速再生や 1〜2 コマ送り、またはデコーダ新規起動直後の `skip = 0`）では従来どおり中間もキャッシュし、一時停止して 1 コマ戻る操作のヒット率を保つ。
- 読み飛ばしループ内では `buf`（`vec![0u8; n]`）を 1 つ確保して使い回し、毎コマのヒープ確保を省く（`cur == idx` または `remember` するとき・`cur == idx - 1` を `prev` に残すときだけ `Rgb` を作る）。
- EOF 時の最後のコマのフォールバック（`:294-304`、旧#153）では、`cache=true` でも `prev`（`cur == idx - 1`）を保持していれば `self.remember_and_view(p, &f)` を直接返し、ffmpeg の再起動を避ける。
- 旧#153・旧#155 の不変条件（1 回目と 2 回目の画素差 0、モニターと書き出しのコマ一致、可変 fps の pts 読み）はすべて維持する。

### 3. `NestMonitor` の再生中解像度上限と `player.setMonitor` の `scale` / `fx` 統一 — `ui/src/components/NestEditor.tsx`・`ui/src/components/Monitor.tsx`・`ui/src/io/player.ts`

- `ui/src/logic/framequeue.ts` に純粋関数 `nestPreviewScale(dispW, vw, dpr, playing)` を置く:
  - 静止時（`playing=false`）: `[0.5, 0.6667, 1]` から `need - 0.02` 以上（従来どおり、最大 `1`）。
  - 再生時（`playing=true`）: `[0.5, 0.6667]` から選択（最大 `0.6667`、1280×720 相当）。
- `player.setMonitor`（`ui/src/io/player.ts:61`）に `scale?: number`・`fx?: boolean` を追加し、`player.query`（`:98-104`）では `scale: this.mon.scale ?? get().scale`・`fx: this.mon.fx ?? this.mon.hide.length === 0` を使う。
- `NestMonitor` 表示中は `useEffect` で `player.setMonitor({ hide: [], fx: showFx, subs: false, scale: playScale })` を登録する（`playScale = nestPreviewScale(dispW, vw, dpr, true)`。再生中は `/frame` と `play_ready` が同じ `scale`・`fx`・`subs=false` になる）。
- 本体 `Monitor`（`ui/src/components/Monitor.tsx:336-338`）は `nestKey` が `null` のときだけ `player.setMonitor({ hide, subs: showSubs, scale })` を登録する（依存配列に `nestKey`・`scale` を含め、`NestEditor` を閉じたら即座に本体側の設定に戻る）。

### 4. 静止中描画の single-flight + latest-wins、2 重 `/frame` 解消、再生中の順序逆転・遅着上書き防止 — `ui/src/logic/framequeue.ts`・`ui/src/state/project.ts`・`ui/src/components/NestEditor.tsx`・`ui/src/components/Monitor.tsx`

- **純粋な制御ロジック（`ui/src/logic/framequeue.ts`）**:
  - `StillQueue<T>`: 静止中の描画を最大 1 本（single-flight）に制限し、実行中に来た新しい要求は最新 1 件（`pending`）だけ覚えておき、完了直後に最新だけ実行する。再生開始時や unmount 時に `clear()` できる。
  - `shouldDrawFrame(mySeq, drawnSeq, latestSeq, play, stillFloorSeq)`:
    - 静止時（`!play`）: `mySeq >= latestSeq` のときのみ描画（従来と同じ）。
    - 再生時（`play`）: 再生が止まったあと（静止描画が要求された `stillFloorSeq` 以前、または現在再生中でない）に着いた再生コマは捨て、かつ `mySeq > drawnSeq` のときのみ描画する（順序逆転によるコマ戻り・停止直後の遅着再生コマによる静止画上書きを防止）。
  - `DocSyncTracker`: `pendingTimer` と `inFlight` を管理し、`isPending()` を返す純粋ヘルパー。
- **`editDoc` 送信待ち中の無駄な `/frame` 抑制（`ui/src/state/project.ts`）**:
  - `DocSyncTracker` を使って `isDocSyncPending(): boolean` を公開する（`editDoc` の 80ms デバウンス中および `call("set_doc")` の完了待ち中は `true`）。
  - `call("set_doc")` は成功・失敗にかかわらず **`finally` で必ず `inFlight` を減らし、`bumpBack()` を 1 回呼ぶ**（失敗時に `isDocSyncPending()` が `true` のまま残ってモニターが固まるのを防ぎ、Rust 側の実状態を描き直す）。
  - `NestMonitor`・`Monitor` の静止中 `useEffect` で、前回の描画から `doc` だけが変わっていて `isDocSyncPending()` が `true` のときは描画をスキップする（80ms 後の `set_doc` 完了 → `backRev++` でちょうど 1 回だけ描く）。
  - 外部からの `doc` 更新（Claude の `set_doc_and_notify`）や `applySnapshot`・`t` / `overrides` / `scale` 変更時は `isDocSyncPending()` が `false`（または他キーも変化）なので即座に描く。

## テスト

- Rust `render/cache.rs`:
  - `no_placeholder_at`: `true`・`false`・`null`・配列の境界（`a <= t < b`）・想定外の形（文字列等 → `None` で安全側フォールバック）
  - `frame_key`: `no_placeholder` の区間終端を変えても、覆われ方（`bool`）が同じコマは鍵が一致し、覆われ方が変わるコマだけ鍵が変わる。他の調整（`dx`・`scale` 等）が変われば鍵が変わる
- Python `engine/test_overrides.py`:
  - `_no_placeholder(o, t)` の境界テスト（`a <= t < b`、端点 `a` で `True`、`b` で `False`）を 1 本追加
- Rust `render/media.rs`:
  - 既存テストすべて（`plain_seek_returns_same_frame_as_sequential_read`・`cached_frame_is_same_on_second_read`・`preview_and_export_pick_the_same_frame`・`last_frame_falls_back_to_previous`・`pool_reads_variable_fps_by_pts`・`export_reads_repeat_and_two_places_without_restart`）が通ること
  - 新規テスト: `skip > 2` で読み飛ばしたとき中間フレームをキャッシュせず（`cache.len()` が要求コマ数だけ）、目標コマは従来どおり 1 回目と 2 回目で画素差 0 であること；`skip <= 2` では中間もキャッシュされること
- TS `ui/test/framequeue.test.ts`:
  - `StillQueue`: 実行中に 3 回要求しても最新の 1 回だけ後続実行される、エラー後も詰まらず次を実行する、`clear()` で保留を捨てる
  - `shouldDrawFrame`: 静止時は最新のみ、再生時は順序逆転した古い到着を捨てて新しい到着は通す、**再生から止めて静止描画を頼んだあとに遅れて着いた再生コマを捨てる**
  - `DocSyncTracker`: 送信中・タイマー中に `isPending()` が `true`、**失敗（例外）時にも `finally` 相当で確実に `false` に戻る**
  - `nestPreviewScale`: 静止時は最大 `1`、再生時は最大 `0.6667`
- `npm run test:all`（手元 kit あり）および `npx tsc --noEmit -p ui` がすべて通ること

## 確かめ方

- **自動テスト + 実動画ベンチマーク**: 1920×1080 60fps のテスト用 mp4 を一時フォルダに生成し、`VideoSource::frame_opt` での 4 倍速・8 倍速再生の 1 コマあたり処理時間・キャッシュ件数を変更前後で比較する。
- **GUI 確認（回の写しで。実際の回は書き換えない）**:
  - 開発版を起動して録画枠（RecWindow）に動画を入れ、速度（%）をドラッグで連続変更したときにプレビューが遅延・詰まりなく追従すること、再生ボタンを押して 4 倍速等で再生したときにコマ戻り・演出キャッシュ再生成の引っかかりが無いことを確かめる。
  - 再生中と一時停止時で画質切替（0.6667 → 高精細）が切り替わること、および `NestEditor` を閉じたら `player.setMonitor` が即座に本体モニターの設定へ戻り、本体モニターで正常に再生できることを確認する。

## 決めたこと（2026-11-30、ユーザー）

- 録画枠エディタ（`NestEditor`）の再生中のプレビュー解像度は **最大 `0.6667`（1280×720 相当）** に抑え、一時停止したら今の高精細（最大 `1.0`）に戻す。
- `play_ready` は動画フレームの未キャッシュで再生を止めない（演出・字幕・声のみのまま）。
- 動画フレームの先読みは今回の 1〜5 の実測結果を見て、まだ必要な場合のみ別ステップ／別 PR で検討する。
