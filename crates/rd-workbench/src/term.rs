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

const SCROLLBACK: usize = 2000;

fn nz(v: u16) -> NonZeroU16 {
    NonZeroU16::new(v.max(1)).unwrap()
}

/// 选区：(行, 列) 起点与终点（含），只在不滚动时有效。
pub type Selection = Option<((u16, u16), (u16, u16))>;

pub struct TermCore {
    session: Arc<Session>,
    sub_id: u64,
    parser: vt100::Parser,
    rx: mpsc::Receiver<SessionEvent>,
    /// 会话已结束（含退出码）
    pub exited: Option<Option<i32>>,
    notify: Notify,
    pub sel: Selection,
}

impl TermCore {
    pub fn attach(session: Arc<Session>, notify: Notify) -> Result<Self> {
        let info = session.info();
        let att = session.attach(info.rows, info.cols)?;
        let (rows, cols) = att.size;
        let mut parser = vt100::Parser::new(nz(rows), nz(cols), SCROLLBACK);
        parser.process(&att.snapshot);
        let (tx, rx) = mpsc::channel();
        let mut events = att.events;
        let wake = notify.clone();
        // 把会话事件转到 std 通道，并在有输出时唤醒界面
        std::thread::Builder::new().name("term-bridge".into()).spawn(move || {
            while let Some(ev) = events.blocking_recv() {
                if tx.send(ev).is_err() {
                    break;
                }
                wake();
            }
            wake(); // 订阅被丢弃或会话结束，也让界面刷新一次
        })?;
        Ok(Self { session, sub_id: att.sub_id, parser, rx, exited: att.exited, notify, sel: None })
    }

    pub fn session_id(&self) -> u64 {
        self.session.id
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
                Ok(SessionEvent::Output(b)) => self.parser.process(&b),
                Ok(SessionEvent::Exited(c)) => self.exited = Some(c),
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    // 订阅被宿主机丢掉（消费太慢）而会话还在：重新挂接，快照会还原当前整屏
                    lost = self.exited.is_none() && self.session.is_running();
                    break;
                }
            }
        }
        if lost {
            if let Ok(fresh) = Self::attach(self.session.clone(), self.notify.clone()) {
                *self = fresh;
            }
        }
        let info = self.session.info();
        if (info.rows, info.cols) != self.size() {
            self.parser.set_size(nz(info.rows), nz(info.cols));
        }
    }

    /// 按界面可用的行列数调整 PTY；最后一个调整的一端为准（与手机端一致）。
    pub fn fit(&mut self, rows: u16, cols: u16) {
        let (rows, cols) = (rows.max(2), cols.max(2));
        if self.exited.is_none() && (rows, cols) != self.size() && self.session.resize(rows, cols).is_ok() {
            self.parser.set_size(nz(rows), nz(cols));
            self.sel = None;
        }
    }

    /// 输入：先回到最新内容、清掉选区，再写给程序。
    pub fn send(&mut self, bytes: &[u8]) {
        self.parser.screen_mut().set_scrollback(0);
        self.sel = None;
        let _ = self.session.write_input(bytes);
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
    pub fn scroll(&mut self, lines: i64) {
        if lines == 0 || self.parser.screen().alternate_screen() {
            return;
        }
        let cur = self.parser.screen().scrollback() as i64;
        self.parser.screen_mut().set_scrollback((cur + lines).max(0) as usize);
        self.sel = None;
    }

    pub fn scrollback(&self) -> usize {
        self.parser.screen().scrollback()
    }

    pub fn selected_text(&self) -> Option<String> {
        let ((r1, c1), (r2, c2)) = self.sel?;
        let ((sr, sc), (er, ec)) = if (r1, c1) <= (r2, c2) { ((r1, c1), (r2, c2)) } else { ((r2, c2), (r1, c1)) };
        let text = self.parser.screen().contents_between(sr, sc, er, ec + 1);
        (!text.trim().is_empty()).then_some(text)
    }

    pub fn kill(&self) {
        let _ = self.session.kill();
    }
}

impl Drop for TermCore {
    fn drop(&mut self) {
        self.session.detach(self.sub_id);
    }
}
