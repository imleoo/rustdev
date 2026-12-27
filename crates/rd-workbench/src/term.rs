//! 终端会话的界面无关部分：挂接宿主机内部的 PTY 会话，用 vt100 维护屏幕，处理尺寸、选区、滚动与输入。
//!
//! 会话由宿主机的 `SessionManager` 持有，手机挂接的是同一个会话，所以两端看到同一屏、都能输入。
//! 这里只是又一个订阅者：丢掉 `TermCore` 只是摘除订阅，不会结束会话。

use crate::Notify;
use anyhow::Result;
use rd_host::session::{Session, SessionEvent};
use std::{
    num::NonZeroU16,
    sync::{mpsc, Arc},
};

const SCROLLBACK: usize = 20_000;

fn nz(v: u16) -> NonZeroU16 {
    NonZeroU16::new(v.max(1)).unwrap()
}

/// 选区：(逻辑行, 列) 起点与终点（含）。
/// 逻辑行 `0` 表示实时屏幕顶行，负数表示历史回滚区里的行（向上滚动 `sb` 行时，视口第 `r` 行对应逻辑行 `r as i32 - sb as i32`）。
pub type Selection = Option<((i32, u16), (i32, u16))>;

/// 远程会话的输出口：输入、改尺寸、结束都发给远程连接，由它转成协议消息。
pub trait RemoteIo: Send + Sync {
    /// 把输入交给远程连接；连接已经没了（通道关闭）返回 `false`，调用方据此知道这次输入没有送出去。
    fn write_input(&self, bytes: &[u8]) -> bool;
    fn resize(&self, rows: u16, cols: u16);
    fn kill(&self);
}

/// 终端背后的会话：宿主机本机的 PTY，或经 server 连到的另一台宿主机上的会话。
enum Backend {
    Local {
        session: Arc<Session>,
        sub_id: u64,
    },
    /// `size` 是已通知对端的行列数（远程没有"会话当前尺寸"可查，自己记）。
    Remote {
        id: u64,
        io: Arc<dyn RemoteIo>,
        size: (u16, u16),
    },
}

pub struct TermCore {
    backend: Backend,
    parser: vt100::Parser,
    rx: mpsc::Receiver<SessionEvent>,
    /// 会话已结束（含退出码）
    pub exited: Option<Option<i32>>,
    notify: Notify,
    pub sel: Selection,
    /// 用户向上翻历史时有新输出到达（提示“回到最新”而不抢走阅读位置）
    unseen_output: bool,
    /// 上一次由本端界面传入 `fit()` 的可用行列数，用于区分“本端窗口真变了”和“每帧重绘”。
    last_fit: Option<(u16, u16)>,
    /// 上一次 `fit()` 时会话的挂接数；变化说明手机等其他端连上或离开了，需要重新适配。
    last_attached: usize,
}

impl TermCore {
    pub fn attach(session: Arc<Session>, notify: Notify) -> Result<Self> {
        let info = session.info();
        let att = session.attach(info.rows, info.cols)?;
        let (rows, cols) = att.size;
        let mut parser = vt100::Parser::new(nz(rows), nz(cols), SCROLLBACK);
        // 先重放历史进滚动缓冲，再用快照覆盖当前屏（手机端同样的顺序）
        parser.process(&att.history.data);
        parser.process(&att.snapshot);
        let (tx, rx) = mpsc::channel();
        let mut events = att.events;
        let wake = notify.clone();
        // 把会话事件转到 std 通道，并在有输出时唤醒界面
        std::thread::Builder::new()
            .name("term-bridge".into())
            .spawn(move || {
                while let Some(ev) = events.blocking_recv() {
                    if tx.send(ev).is_err() {
                        break;
                    }
                    wake();
                }
                wake(); // 订阅被丢弃或会话结束，也让界面刷新一次
            })?;
        Ok(Self {
            backend: Backend::Local {
                session,
                sub_id: att.sub_id,
            },
            parser,
            rx,
            exited: att.exited,
            notify,
            sel: None,
            unseen_output: false,
            last_fit: None,
            last_attached: 0,
        })
    }

    /// 挂接远程会话：`snapshot` 是对端 `Attach` 后给的整屏还原序列，之后的输出从 `rx` 进来。
    pub fn remote(
        id: u64,
        rows: u16,
        cols: u16,
        snapshot: &[u8],
        io: Arc<dyn RemoteIo>,
        rx: mpsc::Receiver<SessionEvent>,
        notify: Notify,
    ) -> Self {
        let mut parser = vt100::Parser::new(nz(rows), nz(cols), SCROLLBACK);
        parser.process(snapshot);
        Self {
            backend: Backend::Remote {
                id,
                io,
                size: (rows, cols),
            },
            parser,
            rx,
            exited: None,
            notify,
            sel: None,
            unseen_output: false,
            last_fit: None,
            last_attached: 0,
        }
    }

    /// 同一会话的快照覆盖实时屏，保留本端面板尺寸和滚动历史，不把同步当成首次挂接。
    pub(crate) fn restore_remote(&mut self, rows: u16, cols: u16, snapshot: &[u8]) {
        self.pump();
        if let Backend::Remote { size, .. } = &mut self.backend {
            *size = (rows, cols);
            self.parser.set_size(nz(rows), nz(cols));
            self.parser.process(snapshot);
            self.sel = None;
        }
    }

    pub fn is_remote(&self) -> bool {
        matches!(self.backend, Backend::Remote { .. })
    }

    pub fn session_id(&self) -> u64 {
        match &self.backend {
            Backend::Local { session, .. } => session.id,
            Backend::Remote { id, .. } => *id,
        }
    }

    pub fn screen(&self) -> &vt100::Screen {
        self.parser.screen()
    }

    /// 屏幕尺寸 (行, 列)。
    pub fn size(&self) -> (u16, u16) {
        let (r, c) = self.parser.screen().size();
        (r.get(), c.get())
    }

    /// 收取新输出、同步手机端调整的尺寸。每次绘制前调用。
    pub fn pump(&mut self) {
        let mut lost = false;
        loop {
            match self.rx.try_recv() {
                Ok(SessionEvent::Output(b)) => {
                    let was_scrolled = self.parser.screen().scrollback() > 0;
                    self.parser.process(&b);
                    if was_scrolled && !b.is_empty() {
                        self.unseen_output = true;
                    }
                }
                Ok(SessionEvent::Exited(c)) => self.exited = Some(c),
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    // 订阅被宿主机丢掉（消费太慢）而会话还在：重新挂接，快照会还原当前整屏
                    lost = self.exited.is_none()
                        && matches!(&self.backend, Backend::Local { session, .. } if session.is_running());
                    break;
                }
            }
        }
        if lost {
            if let Backend::Local { session, .. } = &self.backend {
                let prev_fit = self.last_fit;
                if let Ok(mut fresh) = Self::attach(session.clone(), self.notify.clone()) {
                    fresh.last_fit = prev_fit;
                    fresh.last_attached = self.last_attached;
                    *self = fresh;
                }
            }
        }
        // 手机在连着期间调整了尺寸：跟着改本地屏幕。远程会话由会话列表和整屏快照同步
        if let Backend::Local { session, .. } = &self.backend {
            let info = session.info();
            if (info.rows, info.cols) != self.size() {
                self.parser.set_size(nz(info.rows), nz(info.cols));
            }
        }
    }

    /// 按界面可用的行列数调整 PTY，以宿主机窗口为准。
    ///
    /// 立即模式界面每帧都会调用本方法，只在下面三种时机才真正改 PTY：
    /// - 本端窗口（面板）的可用行列数变了（拖动窗口、切换面板）；
    /// - 会话的挂接数变了（手机等其他端连上或离开）：连上时对方挂接会把 PTY 改成它的尺寸，这里立刻适配回本端窗口；
    /// - 首次调用。
    ///
    /// 其余时候（普通重绘）不动：手机在连着期间自己调整的尺寸（键盘弹出、转屏）不会被下一帧抢回，避免两端互相拉扯。
    pub fn fit(&mut self, rows: u16, cols: u16) {
        let size = (rows.max(2), cols.max(2));
        let (cur, attached) = match &self.backend {
            Backend::Local { session, .. } => {
                let info = session.info();
                ((info.rows, info.cols), info.attached)
            }
            // 远程跟随共享尺寸，只有本端窗口变化时才主动调整
            Backend::Remote { size, .. } => (*size, self.last_attached),
        };
        let changed = self.last_fit != Some(size) || self.last_attached != attached;
        self.last_fit = Some(size);
        self.last_attached = attached;
        if !changed || cur == size {
            return;
        }
        self.apply_size(size);
    }

    /// 主动将 PTY 尺寸适配回本机面板当前记录的尺寸（手机在连着期间调整过尺寸后，用户手动抢回）。
    pub fn force_fit(&mut self) {
        if let Some(size) = self.last_fit {
            self.apply_size(size);
        }
    }

    fn apply_size(&mut self, size: (u16, u16)) {
        if self.exited.is_some() {
            return;
        }
        let ok = match &mut self.backend {
            Backend::Local { session, .. } => session.resize(size.0, size.1).is_ok(),
            Backend::Remote { io, size: sent, .. } => {
                io.resize(size.0, size.1);
                *sent = size;
                true
            }
        };
        if ok {
            self.parser.set_size(nz(size.0), nz(size.1));
            self.sel = None;
        }
    }

    /// 上一次本机面板传进来的可用行列数。
    pub fn last_fit(&self) -> Option<(u16, u16)> {
        self.last_fit
    }

    /// 输入：先回到最新内容、清掉选区，再写给程序。返回是否交给了程序（被拦下或被拒绝为 `false`）。
    pub fn send(&mut self, bytes: &[u8]) -> bool {
        self.parser.screen_mut().set_scrollback(0);
        self.unseen_output = false;
        self.sel = None;
        match &self.backend {
            // 提交门控在宿主机的 Session 里（所有客户端共用）：被拦下或被拒绝都返回 false，原因记在会话上
            Backend::Local { session, .. } => session.write_input(bytes).is_ok(),
            Backend::Remote { io, .. } => io.write_input(bytes),
        }
    }

    pub fn bracketed_paste(&self) -> bool {
        self.parser.screen().bracketed_paste()
    }

    /// 本机会话拒绝过输入（程序长时间不读输入、队列满）且还没确认：之前的输入可能只写进去一部分，
    /// 命令行里是残缺的。状态记在会话上，重新挂接、换界面都还在。在确认之前回车会被拦下（见 [`Self::send`]）。
    pub fn input_refused(&self) -> Option<rd_host::session::Refusal> {
        match &self.backend {
            Backend::Local { session, .. } => session.input_refusal(),
            Backend::Remote { .. } => None, // 远程会话的拒绝由宿主机的 Error 通知
        }
    }

    /// 确认 `seq` 那一次拒绝（界面显示的那一次）；之后又发生的新拒绝不受影响。
    pub fn ack_input_refused(&self, seq: u64) {
        if let Backend::Local { session, .. } = &self.backend {
            session.ack_input_refusal(seq);
        }
    }

    pub fn unseen_output(&self) -> bool {
        self.unseen_output
    }

    pub fn scroll_to_bottom(&mut self) {
        self.parser.screen_mut().set_scrollback(0);
        self.unseen_output = false;
    }

    pub fn paste(&mut self, text: &str) {
        let t = text.replace("\r\n", "\r").replace('\n', "\r");
        if self.parser.screen().bracketed_paste() {
            self.send(format!("\x1b[200~{t}\x1b[201~").as_bytes());
        } else {
            self.send(t.as_bytes());
        }
    }

    pub fn application_cursor(&self) -> bool {
        self.parser.screen().application_cursor()
    }

    pub fn alternate_screen(&self) -> bool {
        self.parser.screen().alternate_screen()
    }

    /// 向上（正）或向下（负）滚动若干行；全屏程序（备用屏幕）没有滚动历史。
    /// 滚动时保留逻辑行选区，不清空选区。
    pub fn scroll(&mut self, lines: i64) {
        if lines == 0 || self.parser.screen().alternate_screen() {
            return;
        }
        let cur = self.parser.screen().scrollback() as i64;
        let next = (cur + lines).max(0) as usize;
        self.parser.screen_mut().set_scrollback(next);
        if self.parser.screen().scrollback() == 0 {
            self.unseen_output = false;
        }
    }

    pub fn scrollback(&self) -> usize {
        self.parser.screen().scrollback()
    }

    /// 滚动缓冲里一共有多少行；备用屏幕没有滚动历史。
    pub fn history_len(&self) -> usize {
        self.parser.screen().scrollback_len()
    }

    /// 在视口 (`row`, `col`) 处滚轮滚了 `lines` 行（正数向上），和常见终端一样分三种：
    /// 程序开了鼠标上报就把滚轮发给它；全屏程序没开鼠标就换成方向键；否则翻本地的滚动历史。
    pub fn wheel(&mut self, lines: i64, row: u16, col: u16) {
        use vt100::{MouseProtocolEncoding as Encoding, MouseProtocolMode as Mode};
        let screen = self.parser.screen();
        let one: Vec<u8> = if matches!(
            screen.mouse_protocol_mode(),
            Mode::PressRelease | Mode::ButtonMotion | Mode::AnyMotion
        ) {
            let button = if lines > 0 { 64 } else { 65 };
            let (x, y) = (col + 1, row + 1);
            if screen.mouse_protocol_encoding() == Encoding::Sgr {
                format!("\x1b[<{button};{x};{y}M").into_bytes()
            } else {
                // 传统编码每个值占一个字节，超出范围的坐标只能截到边界
                let byte = |v: u16| (v + 32).min(255) as u8;
                vec![0x1b, b'[', b'M', byte(button), byte(x), byte(y)]
            }
        } else if screen.alternate_screen() {
            let intro = if screen.application_cursor() {
                b'O'
            } else {
                b'['
            };
            vec![0x1b, intro, if lines > 0 { b'A' } else { b'B' }]
        } else {
            self.scroll(lines);
            return;
        };
        if lines != 0 {
            self.send(&one.repeat(lines.unsigned_abs() as usize));
        }
    }

    /// 视口行号转逻辑行号。
    pub fn view_to_logical(&self, row: u16) -> i32 {
        row as i32 - self.scrollback() as i32
    }

    /// 逻辑行号转当前视口行号；不在当前视口内时返回 `None`。
    pub fn logical_to_view(&self, logical: i32) -> Option<u16> {
        let r = logical + self.scrollback() as i32;
        let rows = self.size().0 as i32;
        (0..rows).contains(&r).then_some(r as u16)
    }

    /// 双击选中光标所在词（支持中文与英文标识符）。
    pub fn select_word(&mut self, row: u16, col: u16) {
        let cols = self.size().1;
        let screen = self.parser.screen();
        let is_word = |c: u16| -> bool {
            screen
                .cell(row, c)
                .map(|cell| {
                    let s = cell.contents();
                    !s.is_empty()
                        && !s.chars().all(|ch| {
                            ch.is_whitespace()
                                || matches!(
                                    ch,
                                    '(' | ')' | '[' | ']' | '{' | '}' | ',' | ';' | '"' | '\''
                                )
                        })
                })
                .unwrap_or(false)
        };
        if !is_word(col) {
            let l = self.view_to_logical(row);
            self.sel = Some(((l, col), (l, col)));
            return;
        }
        let mut start = col;
        while start > 0 && is_word(start - 1) {
            start -= 1;
        }
        let mut end = col;
        while end + 1 < cols && is_word(end + 1) {
            end += 1;
        }
        let l = self.view_to_logical(row);
        self.sel = Some(((l, start), (l, end)));
    }

    /// 三击选中整行。
    pub fn select_line(&mut self, row: u16) {
        let cols = self.size().1;
        let l = self.view_to_logical(row);
        self.sel = Some(((l, 0), (l, cols.saturating_sub(1))));
    }

    /// 提取选区文字（支持历史回滚区和跨屏选区）。
    pub fn selected_text(&mut self) -> Option<String> {
        let ((r1, c1), (r2, c2)) = self.sel?;
        let ((sr, sc), (er, ec)) = if (r1, c1) <= (r2, c2) {
            ((r1, c1), (r2, c2))
        } else {
            ((r2, c2), (r1, c1))
        };
        let orig_sb = self.scrollback();
        let (rows, cols) = self.size();
        let mut out = String::new();
        let mut prev_wrapped = false;
        for (idx, lr) in (sr..=er).enumerate() {
            // 计算能看到逻辑行 `lr` 的 scrollback 值
            let needed_sb = if lr < 0 { (-lr) as usize } else { 0 };
            self.parser.screen_mut().set_scrollback(needed_sb);
            let actual_sb = self.parser.screen().scrollback();
            let vr = lr + actual_sb as i32;
            if vr < 0 || vr >= rows as i32 {
                continue;
            }
            let vr = vr as u16;
            let start_c = if lr == sr { sc } else { 0 };
            let end_c = if lr == er {
                ec.min(cols.saturating_sub(1))
            } else {
                cols.saturating_sub(1)
            };
            let line = self
                .parser
                .screen()
                .contents_between(vr, start_c, vr, end_c + 1);
            if idx > 0 && !prev_wrapped {
                out.push('\n');
            }
            out.push_str(line.trim_end_matches(' '));
            // 本行软换行（自动折行到下一格）时，下一行是同一段文字，不补换行
            prev_wrapped = self.parser.screen().row_wrapped(vr);
        }
        self.parser.screen_mut().set_scrollback(orig_sb);
        (!out.trim().is_empty()).then_some(out)
    }

    /// 在当前可用历史与实时屏幕中搜索关键字（大小写不敏感），返回命中的 `(逻辑行, 起始列, 长度)`。
    pub fn search_history(&mut self, query: &str) -> Vec<(i32, u16, u16)> {
        // 搜索词和正文都逐字符转小写：整串转换会按上下文改写（如词尾 Σ 变 ς），和逐字符转换的正文对不上
        let q_chars: Vec<char> = query.trim().chars().flat_map(char::to_lowercase).collect();
        if q_chars.is_empty() {
            return vec![];
        }
        let orig_sb = self.scrollback();
        let (rows, cols) = self.size();
        // 探测当前可用的最大历史深度
        self.parser.screen_mut().set_scrollback(SCROLLBACK);
        let max_sb = self.parser.screen().scrollback();
        let mut hits = vec![];
        let min_lr = -(max_sb as i32);
        let max_lr = rows as i32 - 1;
        for lr in min_lr..=max_lr {
            let needed_sb = if lr < 0 { (-lr) as usize } else { 0 };
            self.parser.screen_mut().set_scrollback(needed_sb);
            let actual_sb = self.parser.screen().scrollback();
            let vr = lr + actual_sb as i32;
            if vr < 0 || vr >= rows as i32 {
                continue;
            }
            let line = self
                .parser
                .screen()
                .contents_between(vr as u16, 0, vr as u16, cols);
            for (col, len) in find_in_line(&line, &q_chars) {
                hits.push((lr, col, len));
                if hits.len() >= 500 {
                    break;
                }
            }
            if hits.len() >= 500 {
                break;
            }
        }
        self.parser.screen_mut().set_scrollback(orig_sb);
        hits
    }

    /// 滚动使指定逻辑行进入当前视口。
    pub fn scroll_to_logical(&mut self, lr: i32) {
        if self.parser.screen().alternate_screen() {
            return;
        }
        let sb = if lr < 0 { (-lr) as usize } else { 0 };
        self.parser.screen_mut().set_scrollback(sb);
        if self.scrollback() == 0 {
            self.unseen_output = false;
        }
    }

    pub fn kill(&self) {
        match &self.backend {
            Backend::Local { session, .. } => {
                let _ = session.kill();
            }
            Backend::Remote { io, .. } => io.kill(),
        }
    }
}

impl Drop for TermCore {
    fn drop(&mut self) {
        // 远程会话不需要摘除：连接换到别的会话或断开时，对端自己处理
        if let Backend::Local { session, sub_id } = &self.backend {
            session.detach(*sub_id);
        }
    }
}

/// 在一行里大小写不敏感地找 `q`（已转小写的字符序列），返回命中的（起始列, 占用列数），**列是终端格子的列号**：
/// 中文等全角字符占两格，所以按字符宽度累加，绘制高亮时才不会错位。
/// 转小写可能改变字符数（如 `İ` 变成两个字符），所以逐字符转换并记下每个小写字符对应的原文位置，
/// 不能拿转换后字符串的字节偏移去切原文。
fn find_in_line(line: &str, q: &[char]) -> Vec<(u16, u16)> {
    use unicode_width::UnicodeWidthChar;
    if q.is_empty() {
        return vec![];
    }
    let mut lower: Vec<char> = vec![];
    let mut origin: Vec<usize> = vec![];
    // 每个原文字符起点所在的格子列，以及它占的格数（组合字符占 0 格，不改变后面的列）
    let mut cell_start: Vec<u16> = vec![];
    let mut cell_width: Vec<u16> = vec![];
    let mut col = 0u16;
    for (i, ch) in line.chars().enumerate() {
        let w = ch.width().unwrap_or(0) as u16;
        cell_start.push(col);
        cell_width.push(w);
        col = col.saturating_add(w);
        for lc in ch.to_lowercase() {
            lower.push(lc);
            origin.push(i);
        }
    }
    let mut out = vec![];
    let mut at = 0;
    while at + q.len() <= lower.len() {
        if lower[at..at + q.len()] == *q {
            let (first, last) = (origin[at], origin[at + q.len() - 1]);
            let start = cell_start[first];
            let end = cell_start[last] + cell_width[last].max(1); // 至少占一格，免得高亮消失
            out.push((start, end - start));
            at += q.len();
        } else {
            at += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_survives_case_conversion_that_changes_length() {
        let q: Vec<char> = "中".to_lowercase().chars().collect();
        // `İ` 转小写是两个字符（i + 组合点），转换后的字节偏移和原文对不上：不能 panic；
        // 列是终端格子：`İ` 占 1 格，所以“中”从第 1 格开始、占 2 格
        assert_eq!(find_in_line("İ中", &q), vec![(1, 2)]);
        let q: Vec<char> = "abc".chars().collect();
        assert_eq!(find_in_line("xABCabc", &q), vec![(1, 3), (4, 3)]);
        // 搜索词本身含会变长的字符
        let q: Vec<char> = "İ".to_lowercase().chars().collect();
        assert_eq!(find_in_line("a İ b", &q), vec![(2, 1)]);
        assert!(find_in_line("abc", &[]).is_empty());
        // 全角字符占两格：前面有中文时，后面的命中要按格子算，高亮才不会错位
        let q: Vec<char> = "abc".chars().collect();
        assert_eq!(find_in_line("中abc", &q), vec![(2, 3)]);
        assert_eq!(find_in_line("中文中abc", &q), vec![(6, 3)]);
        // 希腊文词尾 Σ：整串转小写会变成 ς，逐字符转换保持 σ，两边用同一种转换才能互相命中
        let q: Vec<char> = "ΣΑΣ".chars().flat_map(char::to_lowercase).collect();
        assert_eq!(find_in_line("ΣΑΣ", &q), vec![(0, 3)]);
        // 命中全角字符本身占两格
        let q: Vec<char> = "文中".chars().collect();
        assert_eq!(find_in_line("中文中abc", &q), vec![(2, 4)]);
    }
    use rd_host::session::{SessionManager, SpawnSpec};

    fn idle_spec() -> SpawnSpec {
        #[cfg(windows)]
        let (program, args) = (
            "cmd.exe".to_string(),
            vec!["/C".into(), "ping -n 6 127.0.0.1 >nul".into()],
        );
        #[cfg(not(windows))]
        let (program, args) = ("/bin/sh".to_string(), vec!["-c".into(), "sleep 5".into()]);
        SpawnSpec {
            program,
            args,
            cwd: None,
            env: Vec::new(),
            rows: 24,
            cols: 80,
        }
    }

    fn size_of(session: &Session) -> (u16, u16) {
        let i = session.info();
        (i.rows, i.cols)
    }

    #[tokio::test]
    async fn fit_follows_the_host_window_and_refits_when_a_remote_viewer_joins_or_leaves() {
        let mgr = SessionManager::new();
        let session = mgr.create("t", idle_spec()).unwrap();
        let notify: Notify = Arc::new(|| {});
        let mut pane = TermCore::attach(session.clone(), notify).unwrap();

        pane.fit(35, 110);
        assert_eq!(size_of(&session), (35, 110));
        pane.fit(36, 112);
        assert_eq!(size_of(&session), (36, 112), "拖动窗口跟着变");

        // 手机挂接：挂接动作把 PTY 改成手机的尺寸，宿主机下一帧自动适配回本机窗口，不必手动拖右栏
        let phone = session.attach(18, 46).unwrap();
        assert_eq!(size_of(&session), (18, 46));
        pane.pump();
        pane.fit(36, 112);
        assert_eq!(size_of(&session), (36, 112));
        assert_eq!(pane.size(), (36, 112));

        // 手机连着期间自己调整（键盘弹出）：普通重绘不抢回，避免两端拉扯
        session.resize(18, 46).unwrap();
        pane.pump();
        pane.fit(36, 112);
        pane.fit(36, 112);
        assert_eq!(size_of(&session), (18, 46));
        assert_eq!(pane.size(), (18, 46));

        // 宿主机窗口被拖动：重新以本机窗口为准
        pane.fit(40, 120);
        assert_eq!(size_of(&session), (40, 120));

        // 手机改了尺寸后离开：下一帧适配回本机窗口，窗口大小没变也一样
        session.resize(18, 46).unwrap();
        session.detach(phone.sub_id);
        pane.pump();
        pane.fit(40, 120);
        assert_eq!(size_of(&session), (40, 120));
        assert_eq!(pane.size(), (40, 120));

        let _ = session.kill();
    }

    #[tokio::test]
    async fn force_fit_takes_the_size_back_after_the_phone_changed_it() {
        let mgr = SessionManager::new();
        let session = mgr.create("t", idle_spec()).unwrap();
        let notify: Notify = Arc::new(|| {});
        let mut pane = TermCore::attach(session.clone(), notify).unwrap();
        pane.fit(35, 110);
        let _phone = session.attach(18, 46).unwrap();
        pane.pump();
        pane.fit(35, 110);
        session.resize(18, 46).unwrap(); // 手机连着期间自己调整
        pane.pump();
        pane.fit(35, 110);
        assert_eq!(size_of(&session), (18, 46));

        pane.force_fit();
        assert_eq!(size_of(&session), (35, 110));
        assert_eq!(pane.size(), (35, 110));

        let _ = session.kill();
    }

    /// 本机会话拒绝输入的状态记在会话上：新建一个终端面板（重新挂接、换界面）仍然看得到，确认后才消失。
    #[cfg(unix)]
    #[tokio::test]
    async fn a_refusal_outlives_the_terminal_pane_and_blocks_enter_until_acknowledged() {
        let mgr = SessionManager::new();
        let spec = SpawnSpec {
            program: "/bin/sh".into(),
            args: vec![
                "-c".into(),
                "stty raw -echo; echo RAW-READY; sleep 30".into(),
            ],
            cwd: None,
            env: Vec::new(),
            rows: 24,
            cols: 80,
        };
        let session = mgr.create("deaf", spec).unwrap();
        let notify: Notify = Arc::new(|| {});
        let mut pane = TermCore::attach(session.clone(), notify.clone()).unwrap();
        for _ in 0..200 {
            pane.pump();
            if pane.screen().contents().contains("RAW-READY") {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(pane.screen().contents().contains("RAW-READY"));
        assert_eq!(pane.input_refused(), None);

        // 程序不读输入：灌到队列满，之后的输入被拒绝
        let chunk = vec![b'x'; 1024];
        let mut refused = false;
        for _ in 0..3000 {
            if !pane.send(&chunk) {
                refused = true;
                break;
            }
        }
        assert!(refused, "队列一直没有报满");
        assert!(pane
            .input_refused()
            .is_some_and(|r| r.why.contains("not accepting input")));

        // 回车和带换行的粘贴被拦下，不会把残缺的命令提交出去
        assert!(!pane.send(b"\r"));
        assert!(!pane.send(b"echo a\recho b\r"));

        // 面板被重新创建（自动重挂、换界面）：状态还在，回车仍被拦
        let mut again = TermCore::attach(session.clone(), notify).unwrap();
        assert!(again.input_refused().is_some(), "重新挂接后拒绝状态不能丢");
        assert!(!again.send(b"\r"));

        // 用户确认之后恢复（这里队列仍是满的，所以输入本身还会再被拒绝，但回车不再被“拦下”）
        let seq = again.input_refused().unwrap().seq;
        again.ack_input_refused(seq);
        assert_eq!(
            pane.input_refused(),
            None,
            "确认记在会话上，两个面板同时生效"
        );
        let _ = session.kill_with_grace(std::time::Duration::from_millis(100));
    }

    /// 重新挂接（订阅被丢、切回后台会话）之后，之前的输出必须还能向上翻到。
    #[cfg(unix)]
    #[tokio::test]
    async fn attaching_to_a_session_with_output_keeps_its_scrollback() {
        let mgr = SessionManager::new();
        let mut spec = idle_spec();
        spec.args = vec![
            "-c".into(),
            "i=1; while [ $i -le 200 ]; do echo line-$i; i=$((i+1)); done; echo DONE; sleep 5"
                .into(),
        ];
        let session = mgr.create("history", spec).unwrap();
        let notify: Notify = Arc::new(|| {});
        let mut probe = TermCore::attach(session.clone(), notify.clone()).unwrap();
        for _ in 0..200 {
            probe.pump();
            if probe.screen().contents().contains("DONE") {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let mut pane = TermCore::attach(session.clone(), notify).unwrap();
        pane.scroll(10_000);
        let top = pane.screen().contents();
        assert!(top.starts_with("line-1\n"), "{top:?}");
        let _ = session.kill();
    }

    #[tokio::test]
    async fn copied_text_joins_soft_wrapped_rows_without_extra_newline() {
        let mgr = SessionManager::new();
        let session = mgr.create("wrap", idle_spec()).unwrap();
        let notify: Notify = Arc::new(|| {});
        let mut pane = TermCore::attach(session.clone(), notify).unwrap();
        pane.fit(5, 10);

        // 15 列文字在 10 列宽的终端里折成两格；格子 0 被软换行，格子 1 是它的延续
        pane.parser.process(b"aaaaabbbbbccccc\r\nZZ\r\n");

        // 选中三行格子：软换行的两行拼成一段，不夹换行符
        pane.sel = Some(((0, 0), (2, 1)));
        let picked = pane.selected_text().expect("应能复制");
        assert_eq!(picked, "aaaaabbbbbccccc\nZZ", "got: {picked:?}");

        // 只选软换行两行的后半段：一样不夹换行
        pane.sel = Some(((0, 7), (1, 2)));
        let picked = pane.selected_text().unwrap();
        assert_eq!(picked, "bbbccc", "got: {picked:?}");

        let _ = session.kill();
    }

    /// 从真正的入口 `search_history` 搜索：希腊词尾 Σ、全角字符前面的列号、大小写不敏感，返回的是终端格子列号。
    #[tokio::test]
    async fn search_history_returns_terminal_cell_columns_for_mixed_scripts() {
        let mgr = SessionManager::new();
        let session = mgr.create("search", idle_spec()).unwrap();
        let notify: Notify = Arc::new(|| {});
        let mut pane = TermCore::attach(session.clone(), notify).unwrap();
        pane.fit(5, 40);
        pane.parser
            .process("ΣΑΣ 中abc\r\nHello WORLD\r\n".as_bytes());
        let only_row = |hits: Vec<(i32, u16, u16)>| -> (u16, u16) {
            assert_eq!(hits.len(), 1, "{hits:?}");
            (hits[0].1, hits[0].2)
        };
        assert_eq!(
            only_row(pane.search_history("ΣΑΣ")),
            (0, 3),
            "词尾 Σ：查询与正文用同一种转换"
        );
        assert_eq!(only_row(pane.search_history("σασ")), (0, 3), "大小写不敏感");
        assert_eq!(
            only_row(pane.search_history("abc")),
            (6, 3),
            "中文占两格：abc 从第 6 格开始"
        );
        assert_eq!(
            only_row(pane.search_history("中")),
            (4, 2),
            "全角字符本身占两格"
        );
        assert_eq!(only_row(pane.search_history("world")), (6, 5));
        assert!(pane.search_history("不存在").is_empty());
        assert!(pane.search_history("   ").is_empty(), "只有空白不搜");
        let _ = session.kill();
    }

    #[tokio::test]
    async fn history_selection_and_search_work_across_scrollback() {
        let mgr = SessionManager::new();
        let session = mgr.create("hist", idle_spec()).unwrap();
        let notify: Notify = Arc::new(|| {});
        let mut pane = TermCore::attach(session.clone(), notify).unwrap();
        pane.fit(5, 40);

        // 灌入 20 行含中文的日志，让前几行滚进历史区
        let mut buf = String::new();
        for i in 1..=20 {
            buf.push_str(&format!("line-{i:02} 中文日志报错\r\n"));
        }
        pane.parser.process(buf.as_bytes());

        // 向上滚动 10 行，历史仍可选中并复制
        pane.scroll(10);
        assert!(pane.scrollback() > 0);
        pane.select_line(0);
        let picked = pane.selected_text().expect("历史区应能复制出选中行");
        assert!(picked.contains("中文日志报错"), "got: {picked}");

        // 继续滚动不应清空选区
        pane.scroll(-2);
        assert!(pane.sel.is_some());

        // 在历史区搜索关键字
        let hits = pane.search_history("line-02");
        assert!(!hits.is_empty(), "应能在历史区搜到 line-02");
        pane.scroll_to_logical(hits[0].0);
        assert!(pane.scrollback() > 0);

        let _ = session.kill();
    }
}
