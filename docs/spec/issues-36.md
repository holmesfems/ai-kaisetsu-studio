# issue #36: 同じトラックの素材 A→B の入り・抜けを、1 つの切り替えとして掛ける

調べた日: 2026-11-29（main `dad2016`）
ユーザーに聞いた日: 2026-11-29（答えは末尾の「決めたこと」。設計はそれに合わせてある）

## 原因

画面の「前のクリップから切り替え」（`ui/src/logic/trans.ts:58` の `linkSwitch`）は、A と B を切れ目を中心に d 秒重ね、
A の抜けと B の入りに同じ種類・長さを付ける（向きのある種類は A を逆向きにする）。時間の上では 1 つの切り替えの形だが、
描くときは別々に計算している:

- `src-tauri/src/render/trans.rs:135` の `state(c, t)` は、クリップ 1 つの `trans_in`・`trans_out` だけを見て見え方を決める
- `src-tauri/src/core/compose.rs:157`（素材のトラック）・`:291`（RecWindow のネストの中）は、クリップごとに `state` → `draw_clip` するだけ
- ワイプの境目は `src-tauri/src/render/layers.rs:105` の `crop_region` が**そのクリップ自身の箱**（置いた位置＋クロップ）の中で決める。
  A と B の位置・大きさが違うと境目が 2 本になり、走査線も 2 本引かれる（issue のスクリーンショット）
- フェード: A は `ease_out(1−k)`、B は `ease_out(k)` で足して 1 にならず、途中で背景が透ける

## 直し方

Premiere と同じく、**編集点（A の終わり = B の始まり）に置く独立した切り替え**を足す。
A の抜け・B の入りからは推し量らない。

### 1. データ — `src-tauri/src/project.rs`

`Track` に `transitions: Vec<EditTrans>` を足す（`#[serde(default, skip_serializing_if = "Vec::is_empty")]`。ネストのトラックも同じ `Track` なので両方に効く）。

```rust
/// 編集点の切り替え（A の終わりと B の始まりが接しているところに置く。Premiere のトランジション）
pub struct EditTrans {
    /// 前のクリップ（A）と後ろのクリップ（B）の id
    pub a: String,
    pub b: String,
    /// 種類: fade / slide / pop / slam / wipe / glitch（Trans と同じ）
    pub kind: String,
    /// 長さ（秒）。0 以下なら既定（0.35 秒）
    pub dur: f64,
    /// 向き: B が入ってくる側（slide）／走査線が走り出す側（wipe）。空なら left
    pub dir: String,
    /// 配置: center（編集点を中央に。既定）/ start（編集点から始まる）/ end（編集点で終わる）
    pub align: String,
}
```

- 「接している」= 同じトラックで `|A.start + A.dur − B.start| ≤ 1/fps`
- 切り替えが掛かる区間（編集点 cut = B.start）: center `[cut − d/2, cut + d/2]`・start `[cut, cut + d]`・end `[cut − d, cut]`。
  d はクリップからはみ出さない長さに丸める（center は `d/2 ≤ min(A.dur, B.dur)`、start は `d ≤ B.dur`、end は `d ≤ A.dur`）
- 編集点に切り替えがあるあいだ、その辺の A の `trans_out`・B の `trans_in` は使わない（画面ではその欄を灰色にして「切り替えが優先されます」と出す）
- ts-rs で `ui/src/gen/` に型を出す（`cargo test -p ak-studio` で作り直し、生成物もコミット）

### 2. 整える（離したら片側に戻す）— Rust と画面の両方、同じ見本で縛る

編集のたびに、トラックの transitions を整える `normalize_transitions(track, fps)`:

- A か B が無い（消した）→ 切り替えを消す
- A と B が接していない（動かした・縮めた）→ 切り替えを消し、**A の抜けと B の入りに同じ種類・長さを付ける**
  （向きのある種類は、B の入りに dir、A の抜けにその逆。今の `linkSwitch` と同じ向きの決め方）
- 同じ (a, b) が 2 つ → 後のものを残す

Rust: `render/trans.rs`（純粋な関数）。MCP の `media_update`・`media_remove`（`src-tauri/src/mediaops.rs`）の後に呼ぶ。
画面: `ui/src/logic/trans.ts` の `normalizeTransitions`。`editDoc`・`editNest` で素材のトラックを変えた後に呼ぶ。
両方を見本 `src-tauri/tests/fixtures/ui_rules.json` に `edit_trans_normalize` の例を足して縛る（`app/rules_fixture.rs` と `ui/test/rules.test.ts`）。

### 3. 見え方 — `src-tauri/src/render/trans.rs`

`pub fn edit_state(et: &EditTrans, a: &MediaClip, b: &MediaClip, t: f64, fps: f64) -> Option<(TransState, TransState)>`
（区間の外なら None）。k = 区間の中の進み（0〜1）。`opacity`・`fade_in/out`・話していない人を暗くする（`speaker_bright`）はクリップごとに今までどおり掛ける。

- **ワイプ**: 境目を 1 本にする。A と B の箱（置いた位置＋クロップ、フレームの画素）を合わせた箱 U の中を、dir の辺から境目が走る
  （位置 = U の辺 + U の幅 × `ease_in_out(k)`）。B は境目の手前、A は境目の先だけを、それぞれ自分の箱の中で描く。走査線は 1 本、U の長さで、B の側で引く
  - `TransState.wipe` を `Option<Wipe { k, dir, keep: Near | Far, frame: Option<[f64; 4]> }>` のように広げ、frame が Some ならその箱で境目を出す（`layers::crop_region`）
  - 箱には素材の大きさが要るので、合成（4.）で A・B の箱を出してから渡す。箱を出す `layers::clip_box(c, ts, scale, origin, k, sw, sh) -> [f64; 4]` を `place`＋クロップから切り出す
- **フェード**: クロスフェード。B = `ease_out(k)`、A = `1 − ease_out(k)`
- **スライド**: 今と同じ見え方（B は dir の側から 160px 来ながら濃く、A は逆の側へ 160px 去りながら薄く）
- **ポップ・スラム・グリッチ**: B に入り、A に抜けを同じ種類で掛ける（今の単独の見え方を区間に合わせて掛けるだけ）
- 区間で A の終わりより後・B の始まりより前も描く（はみ出し分）。画像はそのまま。録画は素材の秒を延ばし、素材の頭・終わりを越えたら端のコマで止める
  （ループのクリップは今までどおり折り返す。`layers::video_src_time` に端で止める分を足す）

### 4. 合成 — `src-tauri/src/core/compose.rs`

- 素材のトラック（`:157`）とネスト（`:291`）の両方で、`clip_live` に加えて「切り替えの区間にかかっている A・B」も描く
- 区間の中では A を先、B を後に描く（トラックの中の順番によらない）
- 2 か所で同じ流れになるので、「トラックの、時刻 t に描くクリップと見え方の並び」を出す関数を 1 つ作り（`layers.rs` か `trans.rs`、純粋な関数）、両方から使う

### 5. 画面

- **タイムライン**（`ui/src/components/Timeline.tsx`・`NestEditor.tsx` のトラック）: 編集点に切り替えの印（区間の幅、ラベルは種類）を A・B の上に重ねて出す。
  押すと選ぶ（選んでいる物の型に「切り替え」を足す）。右クリックで削除（確かめてから）
- **インスペクター**: 切り替えを選んでいるとき、種類・長さ・向き（slide / wipe のとき）・配置（中央・開始・終了）と「削除」。
  素材クリップの「前のクリップから切り替え」ボタンは、`linkSwitch` の代わりに切り替えを作る:
  - 前のクリップ（`prevClip`）と接していれば、その編集点に作る（既にあれば選ぶ）
  - 重なっていれば、A の終わりを B の始まりまで縮めてから作る
  - 離れていれば作らず「前のクリップと接していません」と知らせる
- `linkSwitch` は消す（テスト `ui/test/trans.test.ts`・`ui/test/nestcalc.test.ts` の linkSwitch の分も、新しい作り方のテストに置き換える）
- 画面のロジックは `ui/src/logic/trans.ts`（純粋な関数）に置く: `addTransition`・`normalizeTransitions`・`transitionSpan`（区間。タイムラインの印にも使う。見本で Rust と縛る）
- 今までの回（`linkSwitch` で重ねて作ったもの）はそのまま。直したいところだけ、画面で切り替えを付け直す

### 6. MCP — `src-tauri/src/mediaops.rs`・`mcp/src/main.rs`・`crates/ak-proto`

- `media_update` に `trans_from_prev`（B のクリップに対して、前のクリップとの編集点の切り替え。`{kind, dur, dir, align}`・種類だけの文字列・null で外す）を足す。
  作り方は画面の「前のクリップから切り替え」と同じ（重なっていれば A を縮める、離れていればエラー「前のクリップと接していません」）
- `media_list` の各トラックに `transitions` を出す
- MCP の説明文（`ak-proto` の doc コメント・サーバーの instructions の素材の節）に、A→B の切り替えは `trans_from_prev` を使うことを書く

## テスト

- Rust `render/trans.rs`
  - `edit_state`: 配置ごとの区間（center / start / end）、区間の外は None、d がクリップからはみ出さない
  - ワイプ: A・B の箱の大きさ・位置が違っても境目が同じ位置、k=0 で A だけ・k=1 で B だけ、走査線は B だけ
  - フェード: 各 k で A + B の不透明度（opacity 1 のとき）が 1
  - `normalize_transitions`: 消えたクリップ・離れた（片側の入り・抜けに戻る、向きの逆）・重複
- Rust `render/layers.rs`: `crop_region` が渡された箱で境目を出す、`clip_box` が `place`＋クロップと同じ、録画のはみ出しは端のコマで止まる
- Rust 合成の並び: 区間の中で A が先・B が後、区間の外では今と同じ（切り替えの無いトラックは今と全く同じ並び・見え方）
- Rust `mediaops.rs`: `trans_from_prev` の付け外し・重なりを縮める・離れていればエラー・`media_update` で動かしたら片側に戻る
- `ui/test/trans.test.ts`: `addTransition`（接している・重なっている・離れている）・`normalizeTransitions`・`transitionSpan` の見本
- `trans_curves.json`・`ease.json`・`glitch.json` は変えない。fxkit 側の変更は無い

## 確かめ方

回の写しで、立ち絵のトラックに位置・大きさの違う A・B を接して並べ、B を選んで「前のクリップから切り替え」をワイプ・フェード・スライドで付ける。

- 切れ目の前後のコマを render_still で見る: ワイプの境目・走査線が 1 本で A と B が補い合う、フェードで背景が透けない
- 配置を中央・開始・終了に変えて、タイムラインの印と見え方の区間が合う
- B を右へ動かして離すと、切り替えが消えて A の抜け・B の入りになる（インスペクターで確かめる）
- RecWindow のネストの中でも同じことを見る。切り替えの無いトラック・今までの回の見え方が変わらないことも見る
- MCP の `media_update` の `trans_from_prev` で付けて、`media_list` に出る

## 実装の分け方

1. Rust のデータ・見え方・合成（1.〜4.。Rust 側の normalize も）— 1 コミット
2. 画面（5.）— 1. の型が要るので 1. の後
3. MCP（6.）— 1. の後。2. とは触るファイルが重ならないので並行してよい

## 決めたこと（2026-11-29、ユーザー）

- 切り替えは A の抜け・B の入りから推し量らず、**独立したものとして持つ**（Premiere の仕様に従う）
- ワイプの境目が走る範囲: A と B を合わせた箱
- フェード: クロスフェード
- スライド: 今の見え方のまま
- 配置: 中央・開始・終了の 3 つ（既定は中央）
- A と B を離したら: 切り替えを消し、A の抜け・B の入りに同じ種類・長さを付ける
- 今の回（`linkSwitch` で重ねて作ったもの）: そのまま
- MCP からも付けられるようにする（今回一緒に）
