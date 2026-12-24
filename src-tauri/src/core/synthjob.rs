//! 声の作成の仕事。声のエンジンへの合成の依頼を 1 本ずつ、優先度の順にこなす。
//!
//! 頼み方は 3 つ（優先度の高い順）:
//! 1. 試聴（画面での 1 行。画面の保存前の台本の写しで作る。作り終わるまで呼んだ側が待つ）
//! 2. 再生位置の先の行（再生しながらの作成。呼ぶたびに前の頼みを入れ替える）
//! 3. 一括（画面の「音声を一括作成」・Claude の `voice_synth`・話者の声を変えたための作り直し）
//!
//! 上の物が来たら、いま作っている行が終わったあとの次の 1 行から割り込む。中止も、いま作っている行は最後まで作る。
//! エンジンのエラーが `MAX_FAILS_IN_ROW` 回続いたら、残りは作らずに `stopped` で止まる（止まった理由は進み具合で配る）。
//! 解析へ入れる前に、回の世代とエンジンが頼まれたときと同じか確かめ、違えば捨てる。
//!
//! 仕事の本体（`SynthJob`）は声のエンジンも `Core` も知らない。エンジンを呼ぶ所は `SynthBackend` で渡す
//! （`Core` が本物を、テストが偽物を渡す）。

use super::Core;
use crate::script::Script;
use crate::voice::analysis::Analysis;
use crate::voice::key::vkey;
use crate::voice::layout::voiced_lines;
use ak_proto::ApiError;
use anyhow::{anyhow, Result};
use parking_lot::{Condvar, Mutex};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};
use ts_rs::TS;

/// 声のエンジンが止まっていると 1 行ごとに長く待つので、この回数続けて失敗したら残りはやめる
pub const MAX_FAILS_IN_ROW: usize = 2;

/// 失敗の記録に残す数の上限（1 回の仕事の中）
const MAX_FAILURES: usize = 200;

/// 頼みの優先度（小さいほど先）
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Prio {
    Preview = 0,
    Ahead = 1,
    Batch = 2,
}

/// 仕事の状態
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export)]
pub enum SynthState {
    /// 何も頼まれていない
    Idle,
    /// 作っているか、待ちがある
    Running,
    /// 止まった（理由は `reason`）。次に頼まれたらまた動く
    Stopped,
}

/// 止まった原因
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export)]
pub enum StopCause {
    /// 画面の中止
    Cancel,
    /// 声のエンジンのエラーが続いた
    Errors,
}

/// 作れなかった行
#[derive(Serialize, Deserialize, Clone, Debug, TS)]
#[ts(export)]
pub struct SynthFailure {
    pub line_id: String,
    pub error: ApiError,
    /// 再生しながらの作成（頼みの優先度 2）で作れなかった行か。そうでなければ一括の行
    pub ahead: bool,
}

/// 進み具合（`synth_progress` の知らせの中身）。状態か数が変わるたびに丸ごと配る
#[derive(Serialize, Deserialize, Clone, Debug, TS)]
#[ts(export)]
pub struct SynthProgress {
    /// 知らせの番号（増えていく。画面は古い番号のものを捨てる）
    pub seq: u64,
    pub state: SynthState,
    /// 止まった原因（止まっていなければ無し。中止は作っている行が終わるまで running のまま cause だけ付く）
    pub cause: Option<StopCause>,
    /// 止まった理由（画面の通知にそのまま出す）
    pub reason: Option<String>,
    /// 一括の仕事の、頼まれた行の数と、終わった（作った・失敗・もう作ってあった）行の数。残りは n - i
    pub n: usize,
    pub i: usize,
    /// 一括で作れた行の数・作れなかった行の数
    pub done: usize,
    pub failed: usize,
    /// 再生しながらの作成で、待っている行の数
    pub ahead: usize,
    /// 作れなかった行（一括と再生しながらの作成。今の仕事のもの）
    pub failures: Vec<SynthFailure>,
    /// 待っている行と作っている行（全部の優先度）
    pub busy: Vec<String>,
}

/// 回の世代と声のエンジン。頼まれたときと、解析へ入れるときで同じでなければ、その音声は捨てる
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stamp {
    pub gen: u64,
    pub engine: String,
}

/// 1 行を作った結果
pub enum Made {
    /// 台本の中に無い行
    NotInScript,
    /// 作ったが、頼まれたときから回かエンジンが変わっていたので、解析へ入れずに捨てた
    Stale,
    Made(Analysis),
}

/// 声のエンジンと Core の持ち物に触る所。仕事の本体はこれだけを通して外に触る
pub trait SynthBackend: Send + Sync + 'static {
    /// 今の回の世代とエンジン
    fn stamp(&self) -> Stamp;
    /// 今の台本（頼みに台本の写しが付いていないとき、作る直前にこれを読む）
    fn current_script(&self) -> Option<Script>;
    /// もう今の調整で作ってあるなら、その解析
    fn fresh(&self, s: &Script, line_id: &str) -> Option<Analysis>;
    /// 1 行を作り、`stamp` が今と同じなら解析へ入れる。違えば Stale
    fn make(&self, stamp: &Stamp, s: &Script, line_id: &str) -> Result<Made>;
    /// 進み具合を画面に配る
    fn publish(&self, p: &SynthProgress);
}

type Reply = Result<Option<Analysis>>;

struct Task {
    line_id: String,
    sp: String,
    prio: Prio,
    /// None なら、作る直前の Core の台本で作る
    script: Option<Arc<Script>>,
    stamp: Stamp,
    waiters: Vec<Sender<Reply>>,
    /// 待っていた一括の頼みを引き上げたもの（先の行の入れ替えで落とすときは、一括の待ちへ戻す）
    from_batch: bool,
}

/// 待つ側へ返す、失敗の写し（anyhow は複製できないので、2 人目からは文にして渡す）
fn reply_err(e: &anyhow::Error) -> anyhow::Error {
    anyhow!("{e:#}")
}

fn send_all(waiters: Vec<Sender<Reply>>, r: Reply) {
    match r {
        Ok(a) => {
            for w in waiters {
                let _ = w.send(Ok(a.clone()));
            }
        }
        Err(e) => {
            let mut it = waiters.into_iter();
            // 最初の 1 人には元の失敗をそのまま渡す（種類のコードが残る）
            let first = it.next();
            for w in it {
                let _ = w.send(Err(reply_err(&e)));
            }
            if let Some(w) = first {
                let _ = w.send(Err(e));
            }
        }
    }
}

#[derive(Default)]
struct Inner {
    queues: [VecDeque<Task>; 3],
    inflight: Option<Task>,
    worker: bool,
    stop: Option<(StopCause, String)>,
    fails: usize,
    n: usize,
    i: usize,
    done: usize,
    failed: usize,
    failures: Vec<SynthFailure>,
    /// 行ごとの、最後の結果（None = 作れた、Some = 失敗）。頼むたびにその行の分を消す
    outcomes: HashMap<String, Option<ApiError>>,
    seq: u64,
}

impl Inner {
    fn busy(&self) -> bool {
        self.inflight.is_some() || self.queues.iter().any(|q| !q.is_empty())
    }

    fn pop(&mut self) -> Option<Task> {
        self.queues.iter_mut().find_map(|q| q.pop_front())
    }

    /// 一括の頼みが待ちにも作成中にも無いか（先の行・試聴だけが動いていても、一括の数は数え直してよい）
    fn batch_idle(&self) -> bool {
        self.queues[Prio::Batch as usize].is_empty() && !self.inflight.as_ref().is_some_and(|t| t.prio == Prio::Batch)
    }

    /// 新しい頼みを受ける前の整理: 一括が動いていなければ一括の数を数え直す。止まっていたら動かし直す
    fn begin(&mut self) {
        // 再生しながらの作成（先の行）が続いていても、前の一括の数・失敗を次の一括へ持ち越さない
        if self.batch_idle() {
            self.n = 0;
            self.i = 0;
            self.done = 0;
            self.failed = 0;
            self.failures.clear();
        }
        if self.stop.take().is_some() {
            self.fails = 0;
        }
    }

    /// 待ちの中の同じ行（優先度が違ってもよい）を取り出す
    fn take_queued(&mut self, line_id: &str) -> Option<Task> {
        for q in self.queues.iter_mut() {
            if let Some(p) = q.iter().position(|t| t.line_id == line_id) {
                return q.remove(p);
            }
        }
        None
    }

    fn queued_prio(&self, line_id: &str) -> Option<Prio> {
        [Prio::Preview, Prio::Ahead, Prio::Batch].into_iter().find(|p| self.queues[*p as usize].iter().any(|t| t.line_id == line_id))
    }

    /// 1 行の頼みを足す。同じ行がもう待っている・作っているなら、優先度の高いほうに寄せて待つ人を足す
    fn add(&mut self, mut t: Task) {
        self.outcomes.remove(&t.line_id);
        if let Some(cur) = self.inflight.as_mut().filter(|c| c.line_id == t.line_id) {
            cur.waiters.append(&mut t.waiters);
            return;
        }
        match self.queued_prio(&t.line_id) {
            Some(old) if old <= t.prio => {
                let q = &mut self.queues[old as usize];
                if let Some(c) = q.iter_mut().find(|c| c.line_id == t.line_id) {
                    c.waiters.append(&mut t.waiters);
                }
            }
            Some(_) => {
                // 待っていた低い優先度の物を引き上げる（待つ人は引き継ぐ。一括の数からは外れる）
                if let Some(mut old) = self.take_queued(&t.line_id) {
                    if old.prio == Prio::Batch {
                        self.n = self.n.saturating_sub(1);
                        t.from_batch = true;
                    }
                    t.from_batch |= old.from_batch;
                    t.waiters.append(&mut old.waiters);
                }
                self.push(t);
            }
            None => self.push(t),
        }
    }

    fn push(&mut self, t: Task) {
        if t.prio == Prio::Batch {
            self.n += 1;
        }
        self.queues[t.prio as usize].push_back(t);
    }

    /// 待っている頼みを捨てる（pred に合うもの）。待っている人には Err を返す。捨てた数を返す。
    /// 頼まれた数 `n` は変えない（止めたあとの残り n - i を数えるため。入れ替えのときだけ呼んだ側が引く）
    fn drop_queued(&mut self, prios: &[Prio], why: &str, pred: impl Fn(&Task) -> bool) -> usize {
        let mut gone = 0;
        for p in prios {
            let q = std::mem::take(&mut self.queues[*p as usize]);
            for t in q {
                if pred(&t) {
                    gone += 1;
                    send_all(t.waiters, Err(anyhow!("{why}")));
                } else {
                    self.queues[*p as usize].push_back(t);
                }
            }
        }
        gone
    }

    /// 先の行の頼みを外す。一括から引き上げたものは一括の待ちへ戻し、ほかは待つ人に断りを返す
    fn clear_ahead(&mut self, why: &str) {
        let q = std::mem::take(&mut self.queues[Prio::Ahead as usize]);
        for mut t in q {
            if t.from_batch {
                t.prio = Prio::Batch;
                t.from_batch = false;
                self.push(t);
            } else {
                send_all(t.waiters, Err(anyhow!("{why}")));
            }
        }
    }

    fn snapshot(&mut self) -> SynthProgress {
        self.seq += 1;
        let state = if self.busy() {
            SynthState::Running
        } else if self.stop.is_some() {
            SynthState::Stopped
        } else {
            SynthState::Idle
        };
        let ahead = self.queues[Prio::Ahead as usize].len() + self.inflight.iter().filter(|t| t.prio == Prio::Ahead).count();
        let busy = self.inflight.iter().map(|t| t.line_id.clone()).chain(self.queues.iter().flatten().map(|t| t.line_id.clone())).collect();
        SynthProgress {
            seq: self.seq,
            state,
            cause: self.stop.as_ref().map(|s| s.0),
            reason: self.stop.as_ref().map(|s| s.1.clone()),
            n: self.n,
            i: self.i,
            done: self.done,
            failed: self.failed,
            ahead,
            failures: self.failures.clone(),
            busy,
        }
    }
}

struct Shared {
    m: Mutex<Inner>,
    cv: Condvar,
}

/// 声の作成の仕事（`Core` の持ち物）。複製すると同じ仕事を指す
#[derive(Clone)]
pub struct SynthJob {
    sh: Arc<Shared>,
}

impl Default for SynthJob {
    fn default() -> Self {
        SynthJob::new()
    }
}

/// `SynthJob::wait` の結果
pub struct Waited {
    /// 待っていた行のうち、まだ待ち・作成中のものの数
    pub outstanding: usize,
    /// 止まっているなら、その原因と理由
    pub stop: Option<(StopCause, String)>,
    /// 行ごとの、最後の結果（None = 作れた、Some = 失敗）。結果がまだ無い行は入っていない
    pub outcomes: HashMap<String, Option<ApiError>>,
}

impl SynthJob {
    pub fn new() -> SynthJob {
        SynthJob { sh: Arc::new(Shared { m: Mutex::new(Inner::default()), cv: Condvar::new() }) }
    }

    /// 今の進み具合（番号は進める）
    pub fn progress(&self) -> SynthProgress {
        self.sh.m.lock().snapshot()
    }

    /// 変わったことを配り、待っている人を起こす
    fn changed(&self, be: &Arc<dyn SynthBackend>, g: parking_lot::MutexGuard<'_, Inner>) {
        let mut g = g;
        let p = g.snapshot();
        // 配るのは錠を持ったまま（配る順と番号の順を合わせる）。配る先は仕事に戻ってこない
        be.publish(&p);
        drop(g);
        self.sh.cv.notify_all();
    }

    /// 動かす人（作業の糸）がいなければ起こす
    fn kick(&self, be: &Arc<dyn SynthBackend>) {
        {
            let mut g = self.sh.m.lock();
            if g.worker || !g.busy() {
                return;
            }
            g.worker = true;
        }
        let (job, be) = (self.clone(), be.clone());
        std::thread::spawn(move || job.work(&be));
    }

    /// 画面での 1 行の試聴。作り終わるまで待つのは、返した受け口を読んだ側。台本は画面の写し
    pub fn preview(&self, be: &Arc<dyn SynthBackend>, script: Script, line_id: &str) -> Receiver<Reply> {
        let (tx, rx) = channel();
        let sp = line_sp(&script, line_id);
        let t = Task { line_id: line_id.to_string(), sp, prio: Prio::Preview, script: Some(Arc::new(script)), stamp: be.stamp(), waiters: vec![tx], from_batch: false };
        let mut g = self.sh.m.lock();
        g.begin();
        g.add(t);
        self.changed(be, g);
        self.kick(be);
        rx
    }

    /// 一括の頼み。`lines` は (行の id, 話者)。`replace_sp` があれば、その話者の待っている一括の頼みを先に捨てて入れ替える
    /// （話者の声を変えたための作り直しを、続けて変えたとき）。頼んだ行の数を返す（待ち・作成中の同じ行にまとめた分も数える）。台本が None なら作る直前の Core の台本で作る
    pub fn batch(&self, be: &Arc<dyn SynthBackend>, script: Option<Arc<Script>>, lines: Vec<(String, String)>, replace_sp: Option<&str>) -> usize {
        let stamp = be.stamp();
        let mut g = self.sh.m.lock();
        g.begin();
        if let Some(sp) = replace_sp {
            // 入れ替えで外した分は、頼まれた数からも外す（残りの数 n - i が合うように）
            let gone = g.drop_queued(&[Prio::Batch], "作り直しの頼みを入れ替えました", |t| t.sp == sp);
            g.n = g.n.saturating_sub(gone);
        }
        // 返すのは頼んだ行の数（待ち・作成中の同じ行にまとめた分も含む。0 なら作る物が無い）
        let asked = lines.len();
        for (id, sp) in lines {
            g.add(Task { line_id: id, sp, prio: Prio::Batch, script: script.clone(), stamp: stamp.clone(), waiters: vec![], from_batch: false });
        }
        self.changed(be, g);
        self.kick(be);
        asked
    }

    /// 再生位置の先の行。前の「先の行」の頼みは捨てて入れ替える（空ならやめる）
    pub fn ahead(&self, be: &Arc<dyn SynthBackend>, script: Arc<Script>, lines: Vec<(String, String)>) {
        let stamp = be.stamp();
        let mut g = self.sh.m.lock();
        g.clear_ahead("再生位置が動いたため入れ替えました");
        // 声のエンジンのエラーで止まった後は、再生位置が動いたことでは動き直さない（人が一括・試聴を頼んだときだけ動き直す）
        if matches!(g.stop, Some((StopCause::Errors, _))) {
            self.changed(be, g);
            return;
        }
        if !lines.is_empty() {
            g.begin();
        }
        for (id, sp) in lines {
            g.add(Task { line_id: id, sp, prio: Prio::Ahead, script: Some(script.clone()), stamp: stamp.clone(), waiters: vec![], from_batch: false });
        }
        self.changed(be, g);
        self.kick(be);
    }

    /// 中止: 待っている一括・先の行の頼みを捨てる。作っている行は最後まで作る。捨てるものが無ければ何もしない
    pub fn cancel(&self, be: &Arc<dyn SynthBackend>) {
        let mut g = self.sh.m.lock();
        let gone = g.drop_queued(&[Prio::Ahead, Prio::Batch], "中止しました", |_| true);
        if gone == 0 {
            return; // 作っている行が最後なら、そのまま終わる（中止にはならない）
        }
        g.stop = Some((StopCause::Cancel, "中止しました".to_string()));
        self.changed(be, g);
    }

    /// 回・エンジンを切り替えた: 待っている頼みを全部捨てて、数も止まった印も戻す（作っている行は、解析へ入れる所で捨てられる）
    pub fn reset(&self, be: &Arc<dyn SynthBackend>, why: &str) {
        let mut g = self.sh.m.lock();
        g.drop_queued(&[Prio::Preview, Prio::Ahead, Prio::Batch], why, |_| true);
        g.stop = None;
        g.fails = 0;
        g.n = 0;
        g.i = 0;
        g.done = 0;
        g.failed = 0;
        g.failures.clear();
        g.outcomes.clear();
        self.changed(be, g);
    }

    /// `ids` の行が全部作り終わる・止まる・時間が来るまで待つ
    pub fn wait(&self, ids: &[String], timeout: Duration) -> Waited {
        let deadline = Instant::now() + timeout;
        let mut g = self.sh.m.lock();
        loop {
            let outstanding = ids.iter().filter(|id| g.inflight.as_ref().is_some_and(|t| &t.line_id == *id) || g.queued_prio(id).is_some()).count();
            if outstanding == 0 || g.stop.is_some() || Instant::now() >= deadline {
                let outcomes = ids.iter().filter_map(|id| g.outcomes.get(id).map(|o| (id.clone(), o.clone()))).collect();
                return Waited { outstanding, stop: g.stop.clone(), outcomes };
            }
            self.sh.cv.wait_until(&mut g, deadline);
        }
    }

    /// 作業の糸の本体。待ちが無くなるか止まるまで、優先度の高い順に 1 行ずつ作る
    fn work(&self, be: &Arc<dyn SynthBackend>) {
        // 途中で panic しても、作業の糸が居る印が残って二度と動かなくならないように。
        // ふつうに終わるときは、待ちが無いと見た錠の中で印を外す（外れる前に来た頼みを取りこぼさない）。Guard は panic のときだけ外す
        struct Guard<'a>(&'a SynthJob);
        impl Drop for Guard<'_> {
            fn drop(&mut self) {
                if !std::thread::panicking() {
                    return;
                }
                let mut g = self.0.sh.m.lock();
                g.worker = false;
                if let Some(t) = g.inflight.take() {
                    send_all(t.waiters, Err(anyhow!("声の作成の仕事が途中で止まりました")));
                }
                drop(g);
                self.0.sh.cv.notify_all();
            }
        }
        let _guard = Guard(self);
        loop {
            let (line_id, prio, script, stamp) = {
                let mut g = self.sh.m.lock();
                match g.pop() {
                    Some(t) => {
                        let job = (t.line_id.clone(), t.prio, t.script.clone(), t.stamp.clone());
                        g.inflight = Some(t);
                        let p = g.snapshot();
                        be.publish(&p);
                        job
                    }
                    None => {
                        // 待ちが無い: 錠の中で居る印を外し、終わりを配って、作業の糸をやめる
                        // （錠を放してから外すと、その間に来た頼みを kick が「糸が居る」と見て、誰も作らなくなる）
                        g.worker = false;
                        let p = g.snapshot();
                        be.publish(&p);
                        drop(g);
                        self.sh.cv.notify_all();
                        return;
                    }
                }
            };
            let r = self.make_one(be, &line_id, prio, script, &stamp);
            // 結果を受けて、数・止まるかを決める
            let mut g = self.sh.m.lock();
            let t = g.inflight.take();
            let waiters = t.map(|t| t.waiters).unwrap_or_default();
            let reply: Reply = match r {
                Ok(Outcome::Made(a)) => {
                    g.fails = 0;
                    g.outcomes.insert(line_id.clone(), None);
                    if prio == Prio::Batch {
                        g.done += 1;
                    }
                    Ok(Some(a))
                }
                Ok(Outcome::Skipped(a)) => {
                    // もう作ってあった（失敗が「続いた」の数え方でも、間に挟まれば続いていない）
                    g.fails = 0;
                    g.outcomes.insert(line_id.clone(), None);
                    if prio == Prio::Batch {
                        g.done += 1;
                    }
                    Ok(a)
                }
                Ok(Outcome::Discarded) => {
                    // 回かエンジンが変わった: 結果は残さない（待つ人にはその旨を返す）
                    Err(anyhow!("回か声のエンジンが変わったため、音声は作成しませんでした"))
                }
                Err(e) => {
                    let a = crate::app::error::api_error(&e);
                    g.outcomes.insert(line_id.clone(), Some(a.clone()));
                    if prio == Prio::Batch {
                        g.failed += 1;
                    }
                    if prio != Prio::Preview && g.failures.len() < MAX_FAILURES {
                        g.failures.push(SynthFailure { line_id: line_id.clone(), error: a.clone(), ahead: prio == Prio::Ahead });
                    }
                    g.fails += 1;
                    if g.fails >= MAX_FAILS_IN_ROW {
                        g.stop = Some((StopCause::Errors, format!("声のエンジンのエラーが続いたため: {}", a.message)));
                        g.drop_queued(&[Prio::Preview, Prio::Ahead, Prio::Batch], &format!("声のエンジンのエラーが続いたため作成しませんでした: {}", a.message), |_| true);
                    }
                    Err(e)
                }
            };
            if prio == Prio::Batch {
                g.i += 1;
            }
            send_all(waiters, reply);
            let p = g.snapshot();
            be.publish(&p);
            drop(g);
            self.sh.cv.notify_all();
            // 止まったときは待ちを捨ててあるので、次の周回で待ちが無いことを見て終わる
        }
    }

    /// 1 行を作る（錠は持たない）
    fn make_one(&self, be: &Arc<dyn SynthBackend>, line_id: &str, prio: Prio, script: Option<Arc<Script>>, stamp: &Stamp) -> Result<Outcome> {
        // 積んだときと回・エンジンが違えば、エンジンを呼ばずに捨てる
        if *stamp != be.stamp() {
            return Ok(Outcome::Discarded);
        }
        let s = match script {
            Some(s) => s,
            None => match be.current_script() {
                Some(s) => Arc::new(s),
                None => return Ok(Outcome::Discarded),
            },
        };
        // 試聴は必ず作る（エンジンのキャッシュにあれば速い）。一括・先の行は、もう作ってあれば作らない
        if prio != Prio::Preview {
            if let Some(a) = be.fresh(&s, line_id) {
                return Ok(Outcome::Skipped(Some(a)));
            }
        }
        match be.make(stamp, &s, line_id)? {
            Made::Made(a) => Ok(Outcome::Made(a)),
            Made::NotInScript => Ok(Outcome::Skipped(None)),
            Made::Stale => Ok(Outcome::Discarded),
        }
    }
}

enum Outcome {
    Made(Analysis),
    Skipped(Option<Analysis>),
    Discarded,
}

/// `voice_synth` の返りの state と reason。待たなかった（頼む行が無かった）なら done。
/// 声のエンジンのエラーで止まったら、全部終わっていても stopped（呼び直させない）。中止は、残りがあるときだけ stopped
fn resp_state(w: Option<&Waited>, pending: usize) -> (&'static str, Option<String>) {
    let Some(w) = w else { return ("done", None) };
    match &w.stop {
        Some((StopCause::Errors, r)) => ("stopped", Some(r.clone())),
        Some((StopCause::Cancel, r)) if pending > 0 => ("stopped", Some(r.clone())),
        _ if pending == 0 => ("done", None),
        _ if w.outstanding > 0 => ("running", None),
        _ => ("stopped", Some("声の作成の頼みが取り消されました（回か声のエンジンが変わったためなど）".to_string())),
    }
}

fn line_sp(s: &Script, line_id: &str) -> String {
    voiced_lines(s).into_iter().find(|x| x.l.id == line_id).map(|x| x.l.sp.clone()).unwrap_or_default()
}

// ------------------------------------------------------------------ Core とのつなぎ

impl SynthBackend for Core {
    fn stamp(&self) -> Stamp {
        Stamp { gen: self.vstate.read().gen(), engine: self.settings.get().voice_engine }
    }

    fn current_script(&self) -> Option<Script> {
        self.script()
    }

    fn fresh(&self, s: &Script, line_id: &str) -> Option<Analysis> {
        let l = voiced_lines(s).into_iter().map(|x| x.l).find(|l| l.id == line_id)?;
        let v = self.vstate.read();
        if v.analyses.fresh(s, l) {
            v.analyses.get(&vkey(&l.sp, &l.text)).cloned()
        } else {
            None
        }
    }

    fn make(&self, stamp: &Stamp, s: &Script, line_id: &str) -> Result<Made> {
        self.synth_line(stamp, s, line_id)
    }

    fn publish(&self, p: &SynthProgress) {
        self.emit("synth_progress", p);
    }
}

impl Core {
    fn synth_backend(&self) -> Result<Arc<dyn SynthBackend>> {
        let me = self.me.get().and_then(|w| w.upgrade()).ok_or_else(|| anyhow!("Core が終わっています"))?;
        Ok(me)
    }

    /// 画面での 1 行の試聴（`voice_synth`）。画面の台本（保存前でもよい）の値で作る。台本に無い行は None。作り終わるまで待つ
    pub fn synth_preview(&self, script: Script, line_id: &str) -> Result<Option<Analysis>> {
        let be = self.synth_backend()?;
        let rx = self.synth.preview(&be, script, line_id);
        rx.recv().map_err(|_| anyhow!("声の作成の仕事が止まりました"))?
    }

    /// 一括の頼み（`voice_synth_all`）。台本の中の、今の調整で作った音声が無い行を足す（`sp` があればその話者だけ。
    /// そのときは、その話者の待っている一括の頼みを入れ替える）。足した行の数を返す
    pub fn synth_all(&self, script: Script, sp: Option<&str>) -> Result<usize> {
        let be = self.synth_backend()?;
        let todo = self.todo_lines(&script, sp);
        // 入れ替えは、足す物が無くても行う（声をまた変えて、作り直す行が無くなったとき、前の待ちを捨てる）
        if todo.is_empty() && sp.is_none() {
            return Ok(0);
        }
        Ok(self.synth.batch(&be, Some(Arc::new(script)), todo, sp))
    }

    /// 今の調整で声の無い行（(行の id, 話者)）。sp があればその話者だけ
    fn todo_lines(&self, s: &Script, sp: Option<&str>) -> Vec<(String, String)> {
        let v = self.vstate.read();
        voiced_lines(s)
            .into_iter()
            .map(|x| x.l)
            .filter(|l| sp.map_or(true, |sp| l.sp == sp) && !v.analyses.fresh(s, l))
            .map(|l| (l.id.clone(), l.sp.clone()))
            .collect()
    }

    /// 再生位置の先の行（`voice_synth_ahead`）。前の頼みは入れ替える。空ならやめる
    pub fn synth_ahead(&self, script: Script, line_ids: &[String]) -> Result<()> {
        let be = self.synth_backend()?;
        let lines: Vec<(String, String)> = voiced_lines(&script)
            .into_iter()
            .filter(|x| line_ids.contains(&x.l.id))
            .map(|x| (x.l.id.clone(), x.l.sp.clone()))
            .collect();
        self.synth.ahead(&be, Arc::new(script), lines);
        Ok(())
    }

    /// 一括作成の中止（`voice_synth_cancel`）。作っている行は最後まで作る
    pub fn synth_cancel(&self) {
        if let Ok(be) = self.synth_backend() {
            self.synth.cancel(&be);
        }
    }

    /// 回・声のエンジンを切り替えた: 声の作成の待ちを全部捨てる
    pub(crate) fn synth_reset(&self, why: &str) {
        if let Ok(be) = self.synth_backend() {
            self.synth.reset(&be, why);
        }
    }

    /// 今の進み具合（`voice_synth_progress`）
    pub fn synth_progress(&self) -> SynthProgress {
        self.synth.progress()
    }

    /// Claude の `voice_synth`（`POST /api/voice/synth`）。`lines` は通し番号か行の id（省くと今の調整で声の無い行全部）。
    /// 台本は今の Core の台本。`wait` 秒まで、頼んだ行が作り終わる・止まるのを待つ（呼び出しの糸を塞ぐので、呼ぶ側は専用の糸で）
    pub fn voice_synth_request(&self, req: &ak_proto::http::VoiceSynthReq) -> Result<ak_proto::http::VoiceSynthResp> {
        use ak_proto::http::{VoiceSynthLine, VoiceSynthResp};
        let be = self.synth_backend()?;
        let s = self.script().ok_or_else(|| anyhow!(crate::msg::NO_SCRIPT))?;
        let all = voiced_lines(&s);
        // 対象の行（通し番号 n・id・話者）
        let picked: Vec<(usize, String, String)> = match &req.lines {
            None => {
                let v = self.vstate.read();
                all.iter().filter(|x| !v.analyses.fresh(&s, x.l)).map(|x| (x.n, x.l.id.clone(), x.l.sp.clone())).collect()
            }
            Some(sel) => {
                let mut out = vec![];
                for q in sel {
                    // 文字列はまず行の id として全行を探し、無いときだけ数字として通し番号に当てる
                    let by_n = |n: Option<u64>| all.iter().find(|x| n == Some(x.n as u64));
                    let hit = match q {
                        serde_json::Value::Number(n) => by_n(n.as_u64()),
                        serde_json::Value::String(id) => all.iter().find(|x| &x.l.id == id).or_else(|| by_n(id.parse::<u64>().ok())),
                        _ => None,
                    };
                    let Some(x) = hit else {
                        return Err(crate::app::error::bad_input(format!("行が見つかりません（読み上げる行の通し番号か id を指してください）: {q}")));
                    };
                    if !out.iter().any(|(_, id, _): &(usize, String, String)| id == &x.l.id) {
                        out.push((x.n, x.l.id.clone(), x.l.sp.clone()));
                    }
                }
                out
            }
        };
        let todo: Vec<(String, String)> = {
            let v = self.vstate.read();
            picked.iter().filter(|(_, id, _)| all.iter().find(|x| &x.l.id == id).is_some_and(|x| !v.analyses.fresh(&s, x.l))).map(|(_, id, sp)| (id.clone(), sp.clone())).collect()
        };
        let queued = !todo.is_empty();
        if queued {
            self.synth.batch(&be, None, todo, None);
        }
        let ids: Vec<String> = picked.iter().map(|p| p.1.clone()).collect();
        let timeout = Duration::from_secs(req.wait.unwrap_or(120).min(600));
        let w = if queued { Some(self.synth.wait(&ids, timeout)) } else { None };
        // 行ごとの結果
        let (cur, mut pending) = (self.script().unwrap_or(s), 0usize);
        let mut lines = vec![];
        for (n, id, _) in &picked {
            let a = self.fresh(&cur, id);
            let fail = w.as_ref().and_then(|w| w.outcomes.get(id)).and_then(|o| o.as_ref());
            let (duration, unread, error) = match (fail, a) {
                (Some(f), _) => (None, vec![], Some(f.message.clone())),
                (None, Some(a)) => (Some(a.duration), a.unread.clone(), None),
                (None, None) => {
                    pending += 1;
                    (None, vec![], None)
                }
            };
            lines.push(VoiceSynthLine { n: *n, id: id.clone(), duration, unread, error });
        }
        let (state, reason) = resp_state(w.as_ref(), pending);
        Ok(VoiceSynthResp { state: state.to_string(), reason, lines, pending })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::script::format::{Block, Line};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;

    fn line(id: &str, sp: &str) -> Line {
        Line { id: id.into(), sp: sp.into(), text: format!("文{id}"), start: None, gap_before: None, memo: String::new() }
    }

    fn script(ids: &[&str]) -> Script {
        Script {
            blocks: vec![Block { id: "b".into(), file: None, title: "A".into(), lines: ids.iter().map(|i| line(i, "トーク1")).collect(), notes: String::new() }],
            ..Default::default()
        }
    }

    fn an(id: &str) -> Analysis {
        Analysis { id: id.into(), duration: 1.0, unread: vec![], analyzed_text: String::new(), phonemes: None, phoneme_durations: None, speaker_params: None }
    }

    /// 偽のエンジン: 呼ばれた行を順に記録し、gate があれば 1 行ごとに外から許されるまで止まる。fail に入れた行は失敗する
    struct Fake {
        stamp: Mutex<Stamp>,
        calls: Mutex<Vec<String>>,
        running: AtomicUsize,
        max_running: AtomicUsize,
        started: Mutex<Option<mpsc::Sender<String>>>,
        gate: Mutex<Option<mpsc::Receiver<()>>>,
        fail: Mutex<Vec<String>>,
        made: Mutex<HashMap<String, Analysis>>,
        progress: Mutex<Vec<SynthProgress>>,
        /// 作っている最中に stamp を変える行
        bump_on: Mutex<Option<String>>,
    }

    impl Fake {
        fn new() -> Arc<Fake> {
            Arc::new(Fake {
                stamp: Mutex::new(Stamp { gen: 1, engine: "voisona".into() }),
                calls: Mutex::new(vec![]),
                running: AtomicUsize::new(0),
                max_running: AtomicUsize::new(0),
                started: Mutex::new(None),
                gate: Mutex::new(None),
                fail: Mutex::new(vec![]),
                made: Mutex::new(HashMap::new()),
                progress: Mutex::new(vec![]),
                bump_on: Mutex::new(None),
            })
        }

        /// 1 行ごとに止める。(始まった行の知らせを受ける口, 1 行進める口)
        fn gated(&self) -> (mpsc::Receiver<String>, mpsc::Sender<()>) {
            let (st, sr) = mpsc::channel();
            let (gt, gr) = mpsc::channel();
            *self.started.lock() = Some(st);
            *self.gate.lock() = Some(gr);
            (sr, gt)
        }

        fn be(self: &Arc<Self>) -> Arc<dyn SynthBackend> {
            self.clone()
        }
    }

    impl SynthBackend for Fake {
        fn stamp(&self) -> Stamp {
            self.stamp.lock().clone()
        }
        fn current_script(&self) -> Option<Script> {
            Some(script(&["a", "b", "c", "d", "e", "f"]))
        }
        fn fresh(&self, _s: &Script, line_id: &str) -> Option<Analysis> {
            self.made.lock().get(line_id).cloned()
        }
        fn make(&self, stamp: &Stamp, _s: &Script, line_id: &str) -> Result<Made> {
            let n = self.running.fetch_add(1, Ordering::SeqCst) + 1;
            self.max_running.fetch_max(n, Ordering::SeqCst);
            self.calls.lock().push(line_id.to_string());
            if let Some(tx) = self.started.lock().as_ref() {
                let _ = tx.send(line_id.to_string());
            }
            if let Some(rx) = self.gate.lock().as_ref() {
                let _ = rx.recv_timeout(Duration::from_secs(10));
            }
            if self.bump_on.lock().as_deref() == Some(line_id) {
                self.stamp.lock().gen += 1;
            }
            self.running.fetch_sub(1, Ordering::SeqCst);
            if self.fail.lock().iter().any(|f| f == line_id) {
                return Err(anyhow!("エンジンが応答しません"));
            }
            if *stamp != *self.stamp.lock() {
                return Ok(Made::Stale);
            }
            let a = an(line_id);
            self.made.lock().insert(line_id.to_string(), a.clone());
            Ok(Made::Made(a))
        }
        fn publish(&self, p: &SynthProgress) {
            self.progress.lock().push(p.clone());
        }
    }

    fn ids(v: &[&str]) -> Vec<(String, String)> {
        v.iter().map(|i| (i.to_string(), "トーク1".to_string())).collect()
    }

    fn wait_idle(job: &SynthJob) -> SynthProgress {
        for _ in 0..500 {
            let p = job.progress();
            if p.state != SynthState::Running {
                return p;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("仕事が終わらない");
    }

    #[test]
    fn same_line_asked_twice_is_made_once_and_one_at_a_time() {
        let (job, f) = (SynthJob::new(), Fake::new());
        let be = f.be();
        let (started, go) = f.gated();
        let s = script(&["a", "b", "c"]);
        // 試聴を 2 回（同じ行）・一括で同じ行も頼む
        let r1 = job.preview(&be, s.clone(), "a");
        started.recv_timeout(Duration::from_secs(5)).unwrap(); // a を作り始めた
        let r2 = job.preview(&be, s.clone(), "a");
        job.batch(&be, Some(Arc::new(s)), ids(&["a", "b", "c"]), None);
        for _ in 0..3 {
            go.send(()).unwrap();
        }
        assert_eq!(r1.recv().unwrap().unwrap().unwrap().id, "a");
        assert_eq!(r2.recv().unwrap().unwrap().unwrap().id, "a");
        let p = wait_idle(&job);
        assert_eq!(*f.calls.lock(), ["a", "b", "c"], "a は 1 回だけ作る");
        assert_eq!(f.max_running.load(Ordering::SeqCst), 1, "同時に作らない");
        assert_eq!((p.state, p.n, p.i, p.done, p.failed), (SynthState::Idle, 2, 2, 2, 0), "{p:?}");
    }

    #[test]
    fn higher_priority_cuts_in_from_the_next_line() {
        let (job, f) = (SynthJob::new(), Fake::new());
        let be = f.be();
        let (started, go) = f.gated();
        let s = Arc::new(script(&["a", "b", "c", "d", "e"]));
        job.batch(&be, Some(s.clone()), ids(&["a", "b", "c"]), None);
        assert_eq!(started.recv_timeout(Duration::from_secs(5)).unwrap(), "a");
        // 再生位置の先の行（d）と試聴（e）が来る。作っている a は最後まで作り、次は試聴 → 先の行 → 残りの一括
        job.ahead(&be, s.clone(), ids(&["d"]));
        let rx = job.preview(&be, (*s).clone(), "e");
        for _ in 0..5 {
            go.send(()).unwrap();
        }
        rx.recv().unwrap().unwrap();
        wait_idle(&job);
        assert_eq!(*f.calls.lock(), ["a", "e", "d", "b", "c"]);
    }

    #[test]
    fn ahead_replaces_the_previous_ahead_and_promotes_batch_lines() {
        let (job, f) = (SynthJob::new(), Fake::new());
        let be = f.be();
        let (started, go) = f.gated();
        let s = Arc::new(script(&["a", "b", "c", "d", "e"]));
        job.batch(&be, Some(s.clone()), ids(&["a", "b", "c", "d", "e"]), None);
        assert_eq!(started.recv_timeout(Duration::from_secs(5)).unwrap(), "a");
        job.ahead(&be, s.clone(), ids(&["b", "c"]));
        assert_eq!(job.progress().ahead, 2);
        // 再生位置が進んだ: c と d が先の行。外れた b は一括の待ちに戻る（作られなくなりはしない）
        job.ahead(&be, s.clone(), ids(&["c", "d"]));
        assert_eq!(job.progress().ahead, 2);
        for _ in 0..5 {
            go.send(()).unwrap();
        }
        let p = wait_idle(&job);
        assert_eq!(*f.calls.lock(), ["a", "c", "d", "e", "b"]);
        assert_eq!((p.n, p.i), (3, 3), "{p:?}"); // 一括の数は a・b・e（引き上げた c・d は先の行の数）
    }

    #[test]
    fn cancel_stops_after_the_line_in_flight() {
        let (job, f) = (SynthJob::new(), Fake::new());
        let be = f.be();
        let (started, go) = f.gated();
        let s = Arc::new(script(&["a", "b", "c", "d"]));
        job.batch(&be, Some(s), ids(&["a", "b", "c", "d"]), None);
        assert_eq!(started.recv_timeout(Duration::from_secs(5)).unwrap(), "a");
        job.cancel(&be); // a を作っている最中
        let p = job.progress();
        assert_eq!((p.state, p.cause), (SynthState::Running, Some(StopCause::Cancel)), "作っている行が終わるまでは running");
        go.send(()).unwrap();
        let p = wait_idle(&job);
        assert_eq!(*f.calls.lock(), ["a"], "続きは作らない");
        assert_eq!((p.state, p.cause, p.n, p.i, p.done), (SynthState::Stopped, Some(StopCause::Cancel), 4, 1, 1), "{p:?}"); // 残りは n - i = 3 行
        // 次に頼まれたらまた動く
        job.batch(&be, Some(Arc::new(script(&["b"]))), ids(&["b"]), None);
        go.send(()).unwrap();
        let p = wait_idle(&job);
        assert_eq!((p.state, p.cause, p.done), (SynthState::Idle, None, 1));
        // 何も無いときの中止は何もしない
        let before = f.progress.lock().len();
        job.cancel(&be);
        assert_eq!(f.progress.lock().len(), before);
    }

    #[test]
    fn errors_in_a_row_stop_with_a_reason_and_keep_failures() {
        let (job, f) = (SynthJob::new(), Fake::new());
        let be = f.be();
        *f.fail.lock() = vec!["b".into(), "c".into(), "d".into()];
        job.batch(&be, Some(Arc::new(script(&["a", "b", "c", "d", "e"]))), ids(&["a", "b", "c", "d", "e"]), None);
        let p = wait_idle(&job);
        assert_eq!(*f.calls.lock(), ["a", "b", "c"], "2 回続けて失敗したら残りは作らない");
        assert_eq!(p.state, SynthState::Stopped);
        assert_eq!(p.cause, Some(StopCause::Errors));
        let reason = p.reason.clone().unwrap();
        assert!(reason.starts_with("声のエンジンのエラーが続いたため: ") && reason.contains("エンジンが応答しません"), "{reason}");
        assert_eq!((p.n, p.i, p.done, p.failed), (5, 3, 1, 2), "{p:?}");
        assert_eq!(p.failures.iter().map(|x| x.line_id.as_str()).collect::<Vec<_>>(), ["b", "c"], "行ごとの失敗は残す");
        assert!(p.failures.iter().all(|x| !x.ahead && x.error.message.contains("応答しません")));
        // 間に成功があれば続く
        let (job, f) = (SynthJob::new(), Fake::new());
        *f.fail.lock() = vec!["a".into(), "c".into()];
        job.batch(&f.be(), Some(Arc::new(script(&["a", "b", "c", "d"]))), ids(&["a", "b", "c", "d"]), None);
        let p = wait_idle(&job);
        assert_eq!((p.state, p.done, p.failed), (SynthState::Idle, 2, 2), "{p:?}");
    }

    #[test]
    fn waiters_of_dropped_lines_get_the_reason() {
        let (job, f) = (SynthJob::new(), Fake::new());
        let be = f.be();
        *f.fail.lock() = vec!["a".into(), "b".into()];
        let (started, go) = f.gated();
        let s = script(&["a", "b", "c"]);
        // a（一括）を作っている間に、試聴 b・c が重なる。a・b が続けて失敗して止まり、待っていた c は理由つきで断られる
        job.batch(&be, Some(Arc::new(s.clone())), ids(&["a"]), None);
        started.recv_timeout(Duration::from_secs(5)).unwrap();
        let rb = job.preview(&be, s.clone(), "b");
        let rc = job.preview(&be, s, "c");
        for _ in 0..3 {
            go.send(()).unwrap();
        }
        assert!(rb.recv().unwrap().is_err());
        let e = rc.recv().unwrap().unwrap_err();
        assert!(format!("{e:#}").contains("声のエンジンのエラーが続いたため"), "{e:#}");
        let w = job.wait(&["c".to_string()], Duration::from_millis(50));
        assert_eq!(w.stop.map(|s| s.0), Some(StopCause::Errors));
        assert_eq!(*f.calls.lock(), ["a", "b"]);
    }

    #[test]
    fn stale_generation_is_dropped_not_stored() {
        let (job, f) = (SynthJob::new(), Fake::new());
        let be = f.be();
        // 頼んだあと、作る前に回が変わった: エンジンは呼ばない
        let (started, go) = f.gated();
        let s = Arc::new(script(&["a", "b", "c"]));
        job.batch(&be, Some(s.clone()), ids(&["a", "b", "c"]), None);
        assert_eq!(started.recv_timeout(Duration::from_secs(5)).unwrap(), "a");
        f.stamp.lock().gen += 1; // a を作っている間に回が変わった
        go.send(()).unwrap();
        let p = wait_idle(&job);
        assert_eq!(*f.calls.lock(), ["a"], "b・c は回が違うのでエンジンを呼ばずに捨てる");
        assert!(f.made.lock().is_empty(), "前の回の音声は解析に入れない");
        assert_eq!((p.state, p.failed), (SynthState::Idle, 0), "{p:?}");
        // 回が変わったあとの新しい頼みは作る
        job.batch(&be, Some(s), ids(&["b"]), None);
        go.send(()).unwrap();
        wait_idle(&job);
        assert!(f.made.lock().contains_key("b"));
        // エンジンが変わった場合も同じ
        let f2 = Fake::new();
        let j2 = SynthJob::new();
        let be2 = f2.be();
        let rx = j2.preview(&be2, script(&["a"]), "a");
        rx.recv().unwrap().unwrap();
        f2.stamp.lock().engine = "voicevox".into();
        j2.batch(&be2, Some(Arc::new(script(&["b"]))), ids(&["b"]), None); // 新しい stamp で頼む
        wait_idle(&j2);
        assert!(f2.made.lock().contains_key("b"));
    }

    #[test]
    fn make_that_straddles_a_generation_change_is_discarded() {
        let (job, f) = (SynthJob::new(), Fake::new());
        let be = f.be();
        *f.bump_on.lock() = Some("a".into()); // a を作っている最中に回が変わる
        let rx = job.preview(&be, script(&["a"]), "a");
        let e = rx.recv().unwrap().unwrap_err();
        assert!(format!("{e:#}").contains("回か声のエンジンが変わった"), "{e:#}");
        assert!(f.made.lock().is_empty());
    }

    #[test]
    fn reset_drops_everything_waiting() {
        let (job, f) = (SynthJob::new(), Fake::new());
        let be = f.be();
        let (started, go) = f.gated();
        let s = script(&["a", "b", "c"]);
        job.batch(&be, Some(Arc::new(s.clone())), ids(&["a", "b", "c"]), None);
        started.recv_timeout(Duration::from_secs(5)).unwrap();
        let rx = job.preview(&be, s, "c");
        job.reset(&be, "回を切り替えました");
        let e = rx.recv().unwrap().unwrap_err();
        assert!(format!("{e:#}").contains("回を切り替えました"));
        go.send(()).unwrap();
        let p = wait_idle(&job);
        assert_eq!(*f.calls.lock(), ["a"]);
        assert_eq!(p.n, 0);
    }

    #[test]
    fn speaker_replace_swaps_only_that_speakers_queue() {
        let (job, f) = (SynthJob::new(), Fake::new());
        let be = f.be();
        let (started, go) = f.gated();
        let mut s = script(&["a", "b", "c", "d"]);
        s.blocks[0].lines[1].sp = "トーク2".into();
        s.blocks[0].lines[3].sp = "トーク2".into();
        let lines = vec![("a".into(), "トーク1".into()), ("b".into(), "トーク2".into()), ("c".into(), "トーク1".into()), ("d".into(), "トーク2".into())];
        let s = Arc::new(s);
        job.batch(&be, Some(s.clone()), lines, None);
        assert_eq!(started.recv_timeout(Duration::from_secs(5)).unwrap(), "a");
        // トーク2 の声がまた変わった: その話者の待ち（b・d）を入れ替える（d だけ頼み直す）
        let n = job.batch(&be, Some(s), vec![("d".into(), "トーク2".into())], Some("トーク2"));
        assert_eq!(n, 1);
        for _ in 0..4 {
            go.send(()).unwrap();
        }
        let p = wait_idle(&job);
        assert_eq!(*f.calls.lock(), ["a", "c", "d"], "トーク1 の c は残り、トーク2 は d だけ");
        assert_eq!((p.n, p.i), (3, 3), "入れ替えた分は数から外れる: {p:?}");
    }

    #[test]
    fn progress_numbers_only_go_up_and_end_idle() {
        let (job, f) = (SynthJob::new(), Fake::new());
        job.batch(&f.be(), Some(Arc::new(script(&["a", "b"]))), ids(&["a", "b"]), None);
        wait_idle(&job);
        let ps = f.progress.lock().clone();
        assert!(ps.windows(2).all(|w| w[0].seq < w[1].seq));
        assert_eq!(ps.first().unwrap().state, SynthState::Running);
        let last = ps.last().unwrap();
        assert_eq!((last.state, last.n, last.i), (SynthState::Idle, 2, 2));
        assert!(ps.iter().any(|p| p.busy.contains(&"a".to_string())));
    }

    #[test]
    fn response_state_tells_claude_when_to_stop_calling() {
        let w = |outstanding, stop: Option<(StopCause, &str)>| Waited { outstanding, stop: stop.map(|(c, r)| (c, r.to_string())), outcomes: HashMap::new() };
        assert_eq!(resp_state(None, 0), ("done", None));
        assert_eq!(resp_state(Some(&w(0, None)), 0), ("done", None));
        // 時間切れ: まだ作っている
        assert_eq!(resp_state(Some(&w(2, None)), 2), ("running", None));
        // エンジンのエラーで止まった: 全部の行に結果が付いていても stopped
        assert_eq!(resp_state(Some(&w(0, Some((StopCause::Errors, "声のエンジンのエラーが続いたため: x")))), 0).0, "stopped");
        assert_eq!(resp_state(Some(&w(3, Some((StopCause::Errors, "r")))), 3), ("stopped", Some("r".to_string())));
        // 中止: 残りがあれば stopped、無ければ done
        assert_eq!(resp_state(Some(&w(0, Some((StopCause::Cancel, "中止しました")))), 1), ("stopped", Some("中止しました".to_string())));
        assert_eq!(resp_state(Some(&w(0, Some((StopCause::Cancel, "中止しました")))), 0), ("done", None));
        // 待ちが無いのに終わっていない行がある（回が変わって捨てられた）: stopped
        assert_eq!(resp_state(Some(&w(0, None)), 1).0, "stopped");
    }

    #[test]
    fn wait_returns_when_lines_are_done() {
        let (job, f) = (SynthJob::new(), Fake::new());
        job.batch(&f.be(), Some(Arc::new(script(&["a", "b"]))), ids(&["a", "b"]), None);
        let w = job.wait(&["a".to_string(), "b".to_string()], Duration::from_secs(5));
        assert_eq!(w.outstanding, 0);
        assert!(w.stop.is_none());
        assert_eq!(w.outcomes.len(), 2);
        // 時間切れ
        let (job, f) = (SynthJob::new(), Fake::new());
        let (started, go) = f.gated();
        job.batch(&f.be(), Some(Arc::new(script(&["a"]))), ids(&["a"]), None);
        started.recv_timeout(Duration::from_secs(5)).unwrap();
        let w = job.wait(&["a".to_string()], Duration::from_millis(30));
        assert_eq!(w.outstanding, 1);
        go.send(()).unwrap();
        wait_idle(&job);
    }

    /// 作業の糸が終わる間際に来た頼みを取りこぼさない（待ちが空と見てから居る印を外すまでの隙）
    #[test]
    fn request_right_after_worker_ends_is_not_lost() {
        let f = Fake::new();
        let be = f.be();
        let job = SynthJob::new();
        for k in 0..300 {
            let id = ["a", "b", "c", "d", "e", "f"][k % 6].to_string();
            f.made.lock().remove(&id);
            job.batch(&be, None, vec![(id.clone(), "トーク1".into())], None);
            let w = job.wait(&[id.clone()], Duration::from_secs(5));
            assert_eq!(w.outstanding, 0, "{k} 回目の頼み（{id}）が待ちに残った");
        }
    }

    /// 先の行の頼みが続いていても、次の一括は数え直す（前の一括の数を持ち越さない）
    #[test]
    fn next_batch_recounts_even_while_ahead_keeps_running() {
        let f = Fake::new();
        let be = f.be();
        let job = SynthJob::new();
        let (started, go) = f.gated();
        job.batch(&be, Some(Arc::new(script(&["a"]))), ids(&["a"]), None);
        assert_eq!(started.recv_timeout(Duration::from_secs(5)).unwrap(), "a");
        // 一括の a を作っている間に先の行 b を頼み、a が終わったら b が作成中のまま次の一括を頼む
        job.ahead(&be, Arc::new(script(&["b"])), ids(&["b"]));
        go.send(()).unwrap();
        assert_eq!(started.recv_timeout(Duration::from_secs(5)).unwrap(), "b");
        let n = job.batch(&be, Some(Arc::new(script(&["c", "d"]))), ids(&["c", "d"]), None);
        assert_eq!(n, 2);
        let p = job.progress();
        assert_eq!((p.n, p.i, p.done), (2, 0, 0), "前の一括の数を持ち越さない: {p:?}");
        for _ in 0..3 {
            go.send(()).unwrap();
        }
        wait_idle(&job);
    }

    /// エラーで止まった後は、先の行の頼みでは動き直さない
    #[test]
    fn ahead_does_not_restart_after_errors_stop() {
        let f = Fake::new();
        let be = f.be();
        let job = SynthJob::new();
        *f.fail.lock() = vec!["a".into(), "b".into()];
        job.batch(&be, Some(Arc::new(script(&["a", "b"]))), ids(&["a", "b"]), None);
        let p = wait_idle(&job);
        assert_eq!(p.state, SynthState::Stopped);
        job.ahead(&be, Arc::new(script(&["c"])), ids(&["c"]));
        let p = wait_idle(&job);
        assert_eq!(p.state, SynthState::Stopped, "止まったまま: {p:?}");
        assert_eq!(*f.calls.lock(), ["a", "b"], "c は作らない");
    }

    /// 作ってあった行を挟んだ失敗は「続いた」に数えない
    #[test]
    fn skipped_line_breaks_the_failure_streak() {
        let f = Fake::new();
        let be = f.be();
        let job = SynthJob::new();
        *f.fail.lock() = vec!["a".into(), "c".into()];
        f.made.lock().insert("b".into(), an("b"));
        job.batch(&be, Some(Arc::new(script(&["a", "b", "c", "d"]))), ids(&["a", "b", "c", "d"]), None);
        let p = wait_idle(&job);
        assert_ne!(p.state, SynthState::Stopped, "{p:?}");
        assert_eq!(*f.calls.lock(), ["a", "c", "d"]);
    }

    /// 作成中の行にまとめた分も、頼んだ数に入る（画面が「すべて作成しました」と誤って出さない）
    #[test]
    fn batch_counts_lines_merged_into_running_ones() {
        let f = Fake::new();
        let be = f.be();
        let job = SynthJob::new();
        let (started, go) = f.gated();
        job.ahead(&be, Arc::new(script(&["a"])), ids(&["a"]));
        assert_eq!(started.recv_timeout(Duration::from_secs(5)).unwrap(), "a");
        assert_eq!(job.batch(&be, Some(Arc::new(script(&["a"]))), ids(&["a"]), None), 1);
        go.send(()).unwrap();
        wait_idle(&job);
    }
}
