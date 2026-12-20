//! 桌面端远程 git 视图的请求记账：把“发出的请求”和“收到的应答”按**请求编号**对上。
//!
//! 为什么要编号：没有编号时只能假设应答按请求顺序到达，可是队列满的拒收、超时后的重发、迟到的旧应答
//! 都会打破这个假设——后发的失败先到、旧的成功后到，客户端就把旧结果当成最新（R15-01）。
//! 现在每个请求有自己的编号，宿主机的应答带回同一个编号；**只有当前这个请求的应答才能更新状态**，
//! 被取代的旧请求、重复的、不认识的应答一律忽略。
//!
//! 规则：
//! - 同一份内容（一个项目的状态，或某个路径的 diff）同一时刻只有一个请求在途；用户在途中又要求刷新，
//!   只记一次“回来后补发”，不叠发。
//! - 在途的请求超过 [`STUCK`] 还没应答（应答多半丢了），用户手动刷新才允许发新请求取代它；旧编号作废。
//! - 失败不自动重发：后台轮询只在“没有在途、上次也没失败”时才发，失败要用户手动刷新。
//! - 项目被关闭后，它名下的状态、在途请求一并清掉，迟到的应答找不到对应的编号，被忽略。

use rd_core::proto::GitRequest;
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

/// 请求发出这么久还没有应答，界面提示“仍在等待、可能已过期”。
pub const SLOW: Duration = Duration::from_secs(8);
/// 在途的请求这么久还没应答，才允许手动重发（取代它）。宿主机每个请求都会应答，git 命令自己 10 秒超时。
pub const STUCK: Duration = Duration::from_secs(30);

/// 界面上一份异步加载内容的状态。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Load {
    /// 有可显示的内容（可能带“可能已过期”的说明，见 [`GitSync::note`]）。
    Ready,
    /// 请求在途，还没有内容。
    Loading,
    /// 请求失败（宿主机给了原因），没有内容；不会自动重试。
    Failed(String),
}

/// 一份 git 内容：一个项目的状态，或一个项目里某个路径的 diff（`None` 是整个项目）。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum GitKey {
    Status(String),
    Diff(String, Option<String>),
}

impl GitKey {
    pub fn project(&self) -> &str {
        match self {
            GitKey::Status(p) | GitKey::Diff(p, _) => p,
        }
    }

    fn request(&self) -> GitRequest {
        match self {
            GitKey::Status(p) => GitRequest::Status { project: p.clone() },
            GitKey::Diff(p, path) => GitRequest::Diff {
                project: p.clone(),
                path: path.clone(),
            },
        }
    }
}

#[derive(Debug, Default)]
struct Flight {
    /// 当前在途的请求编号；`None` 表示没有在途请求。
    latest: Option<u64>,
    sent: Option<Instant>,
    /// 最近一次应答是失败时的原因；有新请求发出时清掉（界面显示“刷新中”）。
    failed: Option<String>,
    /// 用户在途中又要求刷新：回来后补发一次。
    again: bool,
}

/// 要发给宿主机的请求：`(编号, 内容)`。
pub type Outgoing = (u64, GitRequest);

/// 收到一个有效应答后的结果。
#[derive(Debug, PartialEq, Eq)]
pub struct Settled {
    pub key: GitKey,
    /// 这个应答是失败（含宿主机报告的失败与种类对不上）。
    pub failed: bool,
    /// 用户在途中要求过刷新：这是要补发的那一个。
    pub follow_up: Option<Outgoing>,
}

#[derive(Debug, Default)]
pub struct GitSync {
    next_id: u64,
    flights: HashMap<GitKey, Flight>,
    /// 还在等应答的请求编号 → 它是为哪份内容发的。
    pending: HashMap<u64, GitKey>,
}

impl GitSync {
    fn start(&mut self, key: &GitKey) -> Outgoing {
        self.next_id += 1;
        let id = self.next_id;
        let f = self.flights.entry(key.clone()).or_default();
        if let Some(old) = f.latest.take() {
            self.pending.remove(&old); // 被取代：它迟到的应答不再认
        }
        f.latest = Some(id);
        f.sent = Some(Instant::now());
        f.failed = None;
        f.again = false;
        self.pending.insert(id, key.clone());
        (id, key.request())
    }

    /// 用户要求（点击、手动刷新）：没有在途请求就发；有在途请求只记一次补发，除非它已经卡死（[`STUCK`]）。
    pub fn request(&mut self, key: &GitKey) -> Option<Outgoing> {
        let f = self.flights.entry(key.clone()).or_default();
        if f.latest.is_some() {
            let stuck = f.sent.is_some_and(|t| t.elapsed() >= STUCK);
            if !stuck {
                f.again = true;
                return None;
            }
        }
        Some(self.start(key))
    }

    /// 后台轮询：没有在途请求、上一次也没有失败才发。
    pub fn poll(&mut self, key: &GitKey) -> Option<Outgoing> {
        let f = self.flights.entry(key.clone()).or_default();
        (f.latest.is_none() && f.failed.is_none()).then(|| self.start(key))
    }

    /// 每帧都可以调用：从来没问过就问一次；返回这份内容现在的加载状态（`has_cache` 为真时已经有内容）。
    pub fn ensure(&mut self, key: &GitKey, has_cache: bool) -> (Load, Option<Outgoing>) {
        if has_cache {
            return (Load::Ready, None);
        }
        let f = self.flights.entry(key.clone()).or_default();
        if f.sent.is_none() {
            return (Load::Loading, Some(self.start(key)));
        }
        (self.load(key), None)
    }

    /// 没有内容时的状态：在途就是“加载中”，失败就带着原因。
    pub fn load(&self, key: &GitKey) -> Load {
        match self.flights.get(key) {
            Some(f) if f.latest.is_some() => Load::Loading,
            Some(Flight {
                failed: Some(e), ..
            }) => Load::Failed(e.clone()),
            _ => Load::Loading,
        }
    }

    /// 没有在途请求（点击要丢旧缓存时据此判断：在途时旧缓存保留，免得闪空白）。
    pub fn is_idle(&self, key: &GitKey) -> bool {
        self.flights.get(key).is_none_or(|f| f.latest.is_none())
    }

    /// 已有内容时对它的说明：刷新失败、或刷新很久没有应答，内容可能已经过期；`None` 表示可以放心当作最新。
    pub fn note(&self, key: &GitKey) -> Option<String> {
        let f = self.flights.get(key)?;
        if f.latest.is_some() {
            return f
                .sent
                .filter(|t| t.elapsed() >= SLOW)
                .map(|_| "刷新很久没有应答，下面可能不是最新的".to_string());
        }
        f.failed
            .as_ref()
            .map(|e| format!("刷新失败，下面可能不是最新的：{e}"))
    }

    /// 编号 `id` 的请求是为哪份内容发的（还在等应答的才有）。
    pub fn key_of(&self, id: u64) -> Option<&GitKey> {
        self.pending.get(&id)
    }

    /// 收到编号 `id` 的应答（`failed` 为失败原因）。只有当前在途的那个请求的应答有效；
    /// 返回 `None` 表示应答被忽略（被取代的旧请求、重复的、不认识的、所属项目已关闭）。
    pub fn on_reply(&mut self, id: u64, failed: Option<String>) -> Option<Settled> {
        let key = self.pending.remove(&id)?;
        let f = self.flights.get_mut(&key)?;
        if f.latest != Some(id) {
            return None;
        }
        f.latest = None;
        f.failed = failed;
        let again = std::mem::take(&mut f.again);
        let was_failure = f.failed.is_some();
        let follow_up = again.then(|| self.start(&key));
        Some(Settled {
            key,
            failed: was_failure,
            follow_up,
        })
    }

    /// 项目被关闭：它名下的记账全部清掉，迟到的应答随之失效。
    pub fn forget_project(&mut self, project: &str) {
        self.flights.retain(|k, _| k.project() != project);
        self.pending.retain(|_, k| k.project() != project);
    }

    /// 清掉一份内容的记账（刷新项目时整体重来）。
    pub fn forget(&mut self, key: &GitKey) {
        self.flights.remove(key);
        self.pending.retain(|_, k| k != key);
    }

    /// 测试用：把某份内容在途请求的发出时间改成过去。
    #[cfg(test)]
    pub fn age(&mut self, key: &GitKey, by: Duration) {
        if let Some(f) = self.flights.get_mut(key) {
            f.sent = Instant::now().checked_sub(by);
        }
    }

    #[cfg(test)]
    pub fn in_flight(&self, key: &GitKey) -> Option<u64> {
        self.flights.get(key).and_then(|f| f.latest)
    }

    #[cfg(test)]
    pub fn pending_len(&self) -> usize {
        self.pending.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status() -> GitKey {
        GitKey::Status("p".into())
    }
    fn diff() -> GitKey {
        GitKey::Diff("p".into(), Some("a.rs".into()))
    }
    fn id(o: Option<Outgoing>) -> u64 {
        o.expect("应当发出请求").0
    }

    #[test]
    fn drawing_every_frame_asks_only_once_and_shows_why_it_failed() {
        let mut g = GitSync::default();
        let k = status();
        let first = g.ensure(&k, false).1;
        let a = id(first);
        for _ in 0..500 {
            assert_eq!(
                g.ensure(&k, false),
                (Load::Loading, None),
                "每帧调用不能每帧发请求"
            );
        }
        assert!(g.on_reply(a, Some("not a repo".into())).is_some());
        for _ in 0..500 {
            assert_eq!(
                g.ensure(&k, false),
                (Load::Failed("not a repo".into()), None)
            );
            assert_eq!(g.poll(&k), None, "失败后不自动重发");
        }
        let b = id(g.request(&k));
        assert_eq!(g.ensure(&k, false).0, Load::Loading);
        assert!(g.on_reply(b, None).is_some());
        assert_eq!(g.ensure(&k, true).0, Load::Ready);
        assert_eq!(g.note(&k), None);
    }

    #[test]
    fn manual_refreshes_during_a_request_collapse_into_one_follow_up() {
        let mut g = GitSync::default();
        let k = status();
        let a = id(g.poll(&k));
        for _ in 0..10 {
            assert_eq!(g.request(&k), None, "在途时不叠发");
        }
        let settled = g.on_reply(a, None).unwrap();
        let b = id(settled.follow_up);
        assert_ne!(a, b);
        assert_eq!(g.on_reply(b, None).unwrap().follow_up, None, "只补发一次");
    }

    /// R15-01：A 卡住超过 30 秒，用户手动刷新发出 B，B 因队满立刻失败，A 之后才成功。
    /// 以前按个数记账，A 的成功被当成最终结果；现在 A 已被取代，它的应答被忽略，状态保持 B 的失败。
    #[test]
    fn a_superseded_requests_late_success_cannot_hide_the_newer_failure() {
        let mut g = GitSync::default();
        let k = status();
        let a = id(g.poll(&k));
        g.age(&k, STUCK + Duration::from_secs(1));
        let b = id(g.request(&k));
        assert_ne!(a, b);
        // B 先到，失败
        assert!(g
            .on_reply(b, Some("too many pending requests".into()))
            .is_some());
        // A 迟到的成功：被忽略
        assert_eq!(g.on_reply(a, None), None, "被取代的请求的应答必须忽略");
        assert!(
            g.note(&k)
                .is_some_and(|n| n.contains("too many pending requests")),
            "{:?}",
            g.note(&k)
        );
        assert_eq!(g.poll(&k), None, "失败状态下后台轮询不能恢复");
        assert_eq!(g.pending_len(), 0);
    }

    #[test]
    fn answers_in_any_order_only_the_current_request_counts() {
        for a_first in [true, false] {
            let mut g = GitSync::default();
            let k = diff();
            let a = id(g.poll(&k));
            g.age(&k, STUCK + Duration::from_secs(1));
            let b = id(g.request(&k));
            let (first, second) = if a_first { (a, b) } else { (b, a) };
            let _ = g.on_reply(
                first,
                if first == b {
                    None
                } else {
                    Some("old failure".into())
                },
            );
            let _ = g.on_reply(
                second,
                if second == b {
                    None
                } else {
                    Some("old failure".into())
                },
            );
            assert_eq!(g.note(&k), None, "a_first={a_first}：以 B 的成功为准");
            assert_eq!(g.load(&k), Load::Loading);
            assert!(g.is_idle(&k));
            assert!(g.poll(&k).is_some(), "B 成功之后恢复正常轮询");
        }
    }

    #[test]
    fn a_lost_answer_does_not_wedge_the_bookkeeping_forever() {
        // 以前按个数记账：重发之后要等两个应答，丢的那个永远不来，状态永远“在途”
        let mut g = GitSync::default();
        let k = status();
        let _lost = id(g.poll(&k));
        g.age(&k, STUCK + Duration::from_secs(1));
        let b = id(g.request(&k));
        assert!(g.on_reply(b, None).is_some());
        assert!(g.is_idle(&k));
        assert!(g.poll(&k).is_some(), "丢了一个应答也不影响之后恢复轮询");
    }

    #[test]
    fn duplicate_and_unknown_answers_are_ignored() {
        let mut g = GitSync::default();
        let k = status();
        let a = id(g.poll(&k));
        assert!(g.on_reply(a, None).is_some());
        assert_eq!(g.on_reply(a, Some("dup".into())), None, "重复的应答");
        assert_eq!(g.on_reply(9999, None), None, "不认识的编号");
        assert_eq!(g.note(&k), None, "重复的失败不能把状态改坏");
    }

    #[test]
    fn answers_for_one_project_never_touch_another() {
        let mut g = GitSync::default();
        let (p, q) = (GitKey::Status("p".into()), GitKey::Status("q".into()));
        let a = id(g.poll(&p));
        let b = id(g.poll(&q));
        assert!(g.on_reply(b, Some("q failed".into())).is_some());
        assert_eq!(g.load(&p), Load::Loading, "p 仍在途");
        assert_eq!(
            g.note(&q).as_deref().map(|n| n.contains("q failed")),
            Some(true)
        );
        assert!(g.on_reply(a, None).is_some());
        assert_eq!(g.note(&p), None);
    }

    #[test]
    fn a_closed_project_is_forgotten_and_its_late_answers_are_ignored() {
        let mut g = GitSync::default();
        let k = status();
        let d = diff();
        let a = id(g.poll(&k));
        let b = id(g.poll(&d));
        g.forget_project("p");
        assert_eq!(g.pending_len(), 0);
        assert_eq!(g.on_reply(a, None), None);
        assert_eq!(g.on_reply(b, None), None);
        // 同名项目重新出现是全新的状态
        assert!(g.ensure(&k, false).1.is_some());
    }

    #[test]
    fn a_slow_request_is_called_out_while_pending_but_not_a_fresh_one() {
        let mut g = GitSync::default();
        let k = status();
        let _a = id(g.poll(&k));
        assert_eq!(g.note(&k), None);
        g.age(&k, SLOW + Duration::from_secs(1));
        assert!(g.note(&k).is_some_and(|n| n.contains("没有应答")));
        assert_eq!(g.request(&k), None, "还没到卡死的程度：仍然只记补发");
    }

    #[test]
    fn clicking_never_leaves_the_old_body_as_the_latest_result() {
        let mut g = GitSync::default();
        let k = diff();
        // 没有在途请求：点击时丢旧缓存（由调用方根据 is_idle 决定），失败后显示失败原因而不是旧正文
        assert!(g.is_idle(&k));
        let a = id(g.request(&k));
        assert!(!g.is_idle(&k));
        assert!(g.on_reply(a, Some("boom".into())).is_some());
        assert_eq!(g.load(&k), Load::Failed("boom".into()));
        assert_eq!(g.poll(&k), None);
    }

    #[test]
    fn ids_are_unique_and_requests_carry_their_key() {
        let mut g = GitSync::default();
        let (i1, r1) = g.poll(&status()).unwrap();
        let (i2, r2) = g.poll(&diff()).unwrap();
        assert_ne!(i1, i2);
        assert_eq!(
            r1,
            GitRequest::Status {
                project: "p".into()
            }
        );
        assert_eq!(
            r2,
            GitRequest::Diff {
                project: "p".into(),
                path: Some("a.rs".into())
            }
        );
    }
}
