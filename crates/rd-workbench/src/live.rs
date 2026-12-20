//! 编辑时的实时语法高亮：编辑缓冲一变就记下新内容，停手一小会儿后在后台重新高亮；
//! 重算期间没变的行沿用旧颜色（按公共前缀和后缀对齐），所以敲字时不会闪成纯文本，也不会卡。

use crate::{
    highlight::{self, Run},
    Notify,
};
use std::{
    sync::{
        mpsc::{channel, Receiver, TryRecvError},
        Arc,
    },
    time::{Duration, Instant},
};

/// 停止输入多久后才重新高亮。
const DEBOUNCE: Duration = Duration::from_millis(150);

/// 后台高亮结果；内容已过期时为 `None`。
type HighlightResult = Option<Vec<Vec<Run>>>;

/// 一行被改动后，沿用旧高亮里仍然有效的部分：改动位置之前的段原样保留，之后的段按长度差平移，
/// 恰好把改动区包在里面的段（在字符串、注释里打字）跟着伸缩；与改动区重叠的其余段丢掉，等重算。
fn shift_runs(old: &str, new: &str, runs: &[Run]) -> Vec<Run> {
    let (ob, nb) = (old.as_bytes(), new.as_bytes());
    let mut p = ob.iter().zip(nb).take_while(|(a, b)| a == b).count();
    while p > 0 && (!old.is_char_boundary(p) || !new.is_char_boundary(p)) {
        p -= 1;
    }
    let mut s = ob
        .iter()
        .rev()
        .zip(nb.iter().rev())
        .take_while(|(a, b)| a == b)
        .count()
        .min(ob.len().min(nb.len()) - p);
    while s > 0 && (!old.is_char_boundary(ob.len() - s) || !new.is_char_boundary(nb.len() - s)) {
        s -= 1;
    }
    let (old_tail, new_tail) = (ob.len() - s, nb.len() - s);
    let shift = |x: u32| (x as i64 + new_tail as i64 - old_tail as i64).max(0) as u32;
    runs.iter()
        .filter_map(|r| {
            if (r.end as usize) <= p {
                Some(*r)
            } else if (r.start as usize) >= old_tail {
                Some(Run {
                    start: shift(r.start),
                    end: shift(r.end),
                    ..*r
                })
            } else if (r.start as usize) <= p && (r.end as usize) >= old_tail {
                Some(Run {
                    end: shift(r.end),
                    ..*r
                })
            } else {
                None
            }
        })
        .collect()
}

/// 把旧行的高亮映射到新行：内容没变的开头几行和结尾几行原样保留；中间被改的部分，
/// 行数没变（在行内打字）就逐行沿用仍然有效的段，行数变了（回车、合并行）先空着等重算。
pub fn remap(old: &[String], old_hl: &[Vec<Run>], new: &[String]) -> Vec<Vec<Run>> {
    let limit = old.len().min(new.len());
    let prefix = (0..limit).take_while(|&i| old[i] == new[i]).count();
    let suffix = (0..limit - prefix)
        .take_while(|&k| old[old.len() - 1 - k] == new[new.len() - 1 - k])
        .count();
    let mut out = vec![Vec::new(); new.len()];
    for (i, slot) in out.iter_mut().enumerate().take(prefix) {
        *slot = old_hl.get(i).cloned().unwrap_or_default();
    }
    for k in 0..suffix {
        out[new.len() - 1 - k] = old_hl.get(old.len() - 1 - k).cloned().unwrap_or_default();
    }
    let (old_mid, new_mid) = (prefix..old.len() - suffix, prefix..new.len() - suffix);
    if old_mid.len() == new_mid.len() {
        for (o, n) in old_mid.zip(new_mid) {
            out[n] = shift_runs(
                &old[o],
                &new[n],
                old_hl.get(o).map_or(&[][..], |r| r.as_slice()),
            );
        }
    }
    out
}

pub struct LiveHighlight {
    rel: String,
    lines: Vec<String>,
    hl: Arc<Vec<Vec<Run>>>,
    /// 内容每变一次加一
    generation: u64,
    /// 已经交给后台（或已算完）的代数
    requested: u64,
    /// 高亮结果每更新一次加一；界面据此判断要不要重新排版
    version: u64,
    changed_at: Option<Instant>,
    pending: Option<(u64, Receiver<HighlightResult>)>,
}

impl LiveHighlight {
    /// `seed` 是和 `lines` 逐行对应的现成高亮（刚进入编辑、内容没变时直接用，不用等重算）。
    pub fn new(rel: &str, lines: Vec<String>, seed: Option<Vec<Vec<Run>>>) -> Self {
        let has_seed = seed.is_some();
        let mut hl = seed.unwrap_or_default();
        hl.resize(lines.len(), Vec::new());
        Self {
            rel: rel.to_string(),
            lines,
            hl: Arc::new(hl),
            generation: 1,
            requested: if has_seed { 1 } else { 0 },
            version: 0,
            changed_at: if has_seed {
                None
            } else {
                Some(Instant::now() - DEBOUNCE)
            },
            pending: None,
        }
    }

    /// 缓冲内容变了就调用（相同内容无副作用）。
    pub fn on_change(&mut self, new: Vec<String>) {
        if new == self.lines {
            return;
        }
        self.hl = Arc::new(remap(&self.lines, &self.hl, &new));
        self.lines = new;
        self.generation += 1;
        self.version += 1;
        self.changed_at = Some(Instant::now());
    }

    pub fn runs(&self) -> Arc<Vec<Vec<Run>>> {
        self.hl.clone()
    }

    pub fn version(&self) -> u64 {
        self.version
    }

    /// 还有改动没重新高亮（界面可以缩短刷新间隔）。
    pub fn waiting(&self) -> bool {
        self.pending.is_some() || self.requested != self.generation
    }

    /// 收后台结果；停手超过防抖时间后开始新一轮。同一时间最多一个后台任务。
    pub fn poll(&mut self, notify: &Notify) {
        if let Some((generation, rx)) = &self.pending {
            match rx.try_recv() {
                Ok(res) => {
                    let g = *generation;
                    self.pending = None;
                    if let (Some(h), true) = (res, g == self.generation) {
                        self.hl = Arc::new(h);
                        self.version += 1;
                    }
                }
                Err(TryRecvError::Disconnected) => self.pending = None,
                Err(TryRecvError::Empty) => {}
            }
        }
        let quiet = self.changed_at.is_none_or(|t| t.elapsed() >= DEBOUNCE);
        if self.pending.is_none() && self.requested != self.generation && quiet {
            self.requested = self.generation;
            if !highlight::supported(&self.rel) {
                return;
            }
            let (rel, lines, generation) = (self.rel.clone(), self.lines.clone(), self.generation);
            let (tx, rx) = channel();
            let notify = notify.clone();
            std::thread::spawn(move || {
                let _ = tx.send(highlight::highlight(&rel, &lines, false));
                notify();
            });
            self.pending = Some((generation, rx));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::highlight::Class;

    fn v(s: &[&str]) -> Vec<String> {
        s.iter().map(|x| x.to_string()).collect()
    }

    fn run(c: Class) -> Vec<Run> {
        vec![Run {
            class: c,
            start: 0,
            end: 1,
        }]
    }

    #[test]
    fn remap_keeps_unchanged_head_and_tail_lines_when_lines_are_inserted_or_deleted() {
        let old = v(&["a", "b", "c", "d"]);
        let hl = vec![
            run(Class::Keyword),
            run(Class::String),
            run(Class::Number),
            run(Class::Comment),
        ];
        // 中间插一行：头两行、尾两行保留
        let new = v(&["a", "b", "X", "c", "d"]);
        let r = remap(&old, &hl, &new);
        assert_eq!(r[0], hl[0]);
        assert_eq!(r[1], hl[1]);
        assert!(r[2].is_empty(), "新行等重算");
        assert_eq!((&r[3], &r[4]), (&hl[2], &hl[3]), "尾部按末尾对齐，没有错位");
        // 删掉中间一行
        let r = remap(&old, &hl, &v(&["a", "d"]));
        assert_eq!((r[0].clone(), r[1].clone()), (hl[0].clone(), hl[3].clone()));
        // 行数不变的修改：被改的那一行沿用旧段（整段被替换时保留原来的类别，重算后会纠正）
        let r = remap(&old, &hl, &v(&["a", "B", "c", "d"]));
        assert!(r.iter().all(|x| !x.is_empty()) && r[1] == hl[1]);
        // 行数变了（回车拆行）：中间部分先空着
        let r = remap(&old, &hl, &v(&["a", "b", "", "c", "d"]));
        assert!(r[2].is_empty() && r[0] == hl[0] && r[3] == hl[2]);
        // 全空与完全不同都不 panic
        assert!(remap(&[], &[], &v(&["x"]))[0].is_empty());
        assert_eq!(remap(&old, &hl, &[]).len(), 0);
        assert!(remap(&old, &hl, &v(&["p", "q"])).iter().all(Vec::is_empty));
    }

    fn r(class: Class, start: u32, end: u32) -> Run {
        Run { class, start, end }
    }

    #[test]
    fn editing_inside_a_line_keeps_runs_before_and_after_and_grows_the_one_around_it() {
        // let s = "ab"; // c      在字符串里打字：字符串段伸长，前后的段保持
        let old = "let s = \"ab\"; // c";
        let runs = vec![
            r(Class::Keyword, 0, 3),
            r(Class::String, 8, 12),
            r(Class::Comment, 14, 18),
        ];
        let new = "let s = \"abXY\"; // c";
        assert_eq!(
            shift_runs(old, new, &runs),
            vec![
                r(Class::Keyword, 0, 3),
                r(Class::String, 8, 14),
                r(Class::Comment, 16, 20)
            ]
        );
        // 在行尾追加：旧段全部保留
        assert_eq!(
            shift_runs("let x", "let x = 1", &[r(Class::Keyword, 0, 3)]),
            vec![r(Class::Keyword, 0, 3)]
        );
        // 删除行尾的字符，注释段缩短
        assert_eq!(
            shift_runs("a // hello", "a // he", &[r(Class::Comment, 2, 10)]),
            vec![r(Class::Comment, 2, 7)]
        );
        // 单字符替换落在关键字内部：这一段保留（重算后会纠正）
        assert_eq!(
            shift_runs("let x", "lXt x", &[r(Class::Keyword, 0, 3)]),
            vec![r(Class::Keyword, 0, 3)]
        );
        // 改动横跨两段的边界：被牵连的段都丢掉，等重算
        assert_eq!(
            shift_runs(
                "xx yyyy",
                "xZZZyy",
                &[r(Class::String, 0, 2), r(Class::Number, 3, 7)]
            ),
            Vec::<Run>::new()
        );
        // 中文：偏移始终落在字符边界上
        let out = shift_runs("a中b", "a中文b", &[r(Class::String, 0, 5)]);
        assert!(
            out.iter()
                .all(|x| "a中文b".is_char_boundary(x.start as usize)
                    && "a中文b".is_char_boundary(x.end as usize)),
            "{out:?}"
        );
        // remap：同一行数的修改逐行沿用
        let rm = remap(
            &v(&["a", "let s"]),
            &[vec![], vec![r(Class::Keyword, 0, 3)]],
            &v(&["a", "let s = 1"]),
        );
        assert_eq!(rm[1], vec![r(Class::Keyword, 0, 3)]);
    }

    #[test]
    fn typing_keeps_old_colors_immediately_and_new_colors_arrive_after_the_debounce() {
        let notify: Notify = Arc::new(|| {});
        let lines = v(&["fn a() {}", "let x = 1;"]);
        let seed = highlight::highlight("a.rs", &lines, false).unwrap();
        let mut live = LiveHighlight::new("a.rs", lines.clone(), Some(seed.clone()));
        live.poll(&notify);
        assert!(!live.waiting(), "有现成高亮时不用重算");
        assert_eq!(*live.runs(), seed);

        // 改第二行：第一行颜色立刻还在；第二行先空着
        live.on_change(v(&["fn a() {}", "let y = 22;"]));
        let r = live.runs();
        assert_eq!(r[0], seed[0]);
        assert!(
            r[1].iter()
                .any(|x| x.class == Class::Keyword && x.start == 0 && x.end == 3),
            "改动之前的 let 立刻保持着色：{:?}",
            r[1]
        );
        assert!(
            !r[1].iter().any(|x| x.class == Class::Number),
            "新输入的 22 要等重算"
        );
        assert!(live.waiting());
        live.poll(&notify);
        assert!(live.pending.is_none(), "还在防抖时间内，不启动后台任务");

        let mut done = false;
        for _ in 0..400 {
            live.poll(&notify);
            if !live.waiting() {
                done = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        assert!(done, "后台高亮应当完成");
        assert!(
            live.runs()[1].iter().any(|r| r.class == Class::Number),
            "{:?}",
            live.runs()[1]
        );

        // 内容没变不算改动
        let v0 = live.version();
        live.on_change(v(&["fn a() {}", "let y = 22;"]));
        assert_eq!(live.version(), v0);
    }

    #[test]
    fn a_file_type_without_syntax_stays_plain_and_stops_waiting() {
        let notify: Notify = Arc::new(|| {});
        let mut live = LiveHighlight::new("notes.txt", v(&["hello"]), None);
        live.poll(&notify);
        assert!(!live.waiting());
        assert!(live.runs().iter().all(Vec::is_empty));
    }
}
