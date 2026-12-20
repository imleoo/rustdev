//! Unix 上读写 PTY 主端的**可取消**阻塞 I/O。
//!
//! 为什么不用 portable-pty 给的 reader / writer：它们是阻塞的，没法取消。会话里的进程退出之后，如果有后台程序
//! 还握着这个终端（Linux 上很常见），读不到 EOF，读线程会一直阻塞；程序不读输入、内核缓冲写满时，写线程也一直
//! 阻塞在 `write` 上。线程和文件描述符因此无限期滞留，历史会话越积越多。
//!
//! 这里自己 `dup` 主端的描述符，设成非阻塞，用 `poll` 带超时等待可读/可写，每轮检查停止标志：
//! 会话收尾（进程退出、排空输出的宽限期过后）置位，读写线程在 [`POLL_MS`] 之内结束并关闭自己的描述符。
//! 描述符副本共享同一个打开的文件描述（非阻塞标志也是共享的），所以 portable-pty 自己的 `resize` 等调用不受影响。

use std::{
    fs::File,
    io,
    os::fd::{AsRawFd, FromRawFd, RawFd},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed},
        mpsc::{Receiver, RecvTimeoutError},
    },
    time::Duration,
};

/// 每轮等待的最长时间，也是停止标志被注意到的最长延迟。
pub const POLL_MS: i32 = 100;

/// 复制一份描述符（带 close-on-exec，不会漏给子进程）。
pub fn dup_fd(fd: RawFd) -> io::Result<File> {
    // SAFETY: fcntl(F_DUPFD_CLOEXEC) 只复制描述符；成功时返回的新描述符归我们所有，交给 File 管理。
    let new = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 0) };
    if new < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { File::from_raw_fd(new) })
}

/// 设成非阻塞（对共享同一个打开文件描述的所有副本生效）。
pub fn set_nonblocking(fd: RawFd) -> io::Result<()> {
    // SAFETY: 只读写文件状态标志。
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFL);
        if flags < 0 || libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) < 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

/// 等描述符就绪（或超时）。被信号打断当作超时，由调用方的循环重试。
fn wait(fd: RawFd, events: i16) -> io::Result<i16> {
    let mut p = libc::pollfd {
        fd,
        events,
        revents: 0,
    };
    // SAFETY: p 是有效的 pollfd，数量为 1。
    let n = unsafe { libc::poll(&mut p, 1, POLL_MS) };
    if n < 0 {
        let e = io::Error::last_os_error();
        return if e.kind() == io::ErrorKind::Interrupted {
            Ok(0)
        } else {
            Err(e)
        };
    }
    Ok(if n == 0 { 0 } else { p.revents })
}

/// 读取循环的结束原因。
#[derive(Debug, PartialEq, Eq)]
pub enum ReadEnd {
    /// 对端关闭（macOS 读到 0，Linux 读到 EIO）：输出已经读完。
    Eof,
    /// 停止标志被置位：没读完也不再读。
    Stopped,
}

/// 一直读，把每一块交给 `on_data`，直到 EOF 或停止。
pub fn read_loop(file: &File, stop: &AtomicBool, mut on_data: impl FnMut(&[u8])) -> ReadEnd {
    let fd = file.as_raw_fd();
    let mut buf = vec![0u8; 16 * 1024];
    loop {
        if stop.load(Relaxed) {
            return ReadEnd::Stopped;
        }
        match wait(fd, libc::POLLIN) {
            Ok(0) => continue,
            Ok(_) => {}
            Err(_) => return ReadEnd::Eof,
        }
        // SAFETY: buf 是有效的可写缓冲区，长度准确。
        let n = unsafe { libc::read(fd, buf.as_mut_ptr().cast(), buf.len()) };
        if n > 0 {
            on_data(&buf[..n as usize]);
        } else if n == 0 {
            return ReadEnd::Eof;
        } else {
            match io::Error::last_os_error().kind() {
                io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted => {}
                // Linux 上对端关闭时读到 EIO，等同 EOF
                _ => return ReadEnd::Eof,
            }
        }
    }
}

/// 把 `data` 全部写出去；写不动（缓冲满）时每 [`POLL_MS`] 看一次停止标志，停止了就放弃（`TimedOut`）。
pub fn write_all_cancellable(file: &File, mut data: &[u8], stop: &AtomicBool) -> io::Result<()> {
    let fd = file.as_raw_fd();
    while !data.is_empty() {
        // SAFETY: data 是有效的只读缓冲区，长度准确。
        let n = unsafe { libc::write(fd, data.as_ptr().cast(), data.len()) };
        if n > 0 {
            data = &data[n as usize..];
            continue;
        }
        if n == 0 {
            return Err(io::Error::new(io::ErrorKind::WriteZero, "write returned 0"));
        }
        let e = io::Error::last_os_error();
        match e.kind() {
            io::ErrorKind::Interrupted => {}
            io::ErrorKind::WouldBlock => {
                if stop.load(Relaxed) {
                    return Err(io::Error::new(io::ErrorKind::TimedOut, "stopped"));
                }
                wait(fd, libc::POLLOUT)?;
            }
            _ => return Err(e),
        }
    }
    Ok(())
}

/// 减去 `n`，不会下溢（写线程收尾清零与并发的入队回滚可能交错）。
pub fn sub_saturating(counter: &AtomicUsize, n: usize) {
    let _ = counter.fetch_update(Relaxed, Relaxed, |v| Some(v.saturating_sub(n)));
}

/// 写线程：按顺序把队列里的块写出去；停止、写失败或发送端全部关闭就结束。
/// 结束时把队列里没写的块和字节记账一并清掉（`queued` 归零），之后入队的都会因通道已断开而回滚。
pub fn write_loop(file: File, rx: Receiver<Vec<u8>>, stop: &AtomicBool, queued: &AtomicUsize) {
    loop {
        match rx.recv_timeout(Duration::from_millis(POLL_MS as u64)) {
            Ok(data) => {
                let ok = write_all_cancellable(&file, &data, stop).is_ok();
                sub_saturating(queued, data.len());
                if !ok {
                    break;
                }
            }
            Err(RecvTimeoutError::Timeout) => {
                if stop.load(Relaxed) {
                    break;
                }
            }
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    for data in rx.try_iter() {
        sub_saturating(queued, data.len());
    }
    drop(rx);
    queued.store(0, Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::Write,
        sync::{mpsc, Arc},
        time::Instant,
    };

    /// 一对管道：返回（读端, 写端），都是 File。
    fn pipe() -> (File, File) {
        let mut fds = [0 as RawFd; 2];
        // SAFETY: fds 有两个元素，pipe 写入两个新描述符，随后交给 File 管理。
        assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
        unsafe { (File::from_raw_fd(fds[0]), File::from_raw_fd(fds[1])) }
    }

    #[test]
    fn reader_delivers_data_then_reports_eof() {
        let (r, mut w) = pipe();
        set_nonblocking(r.as_raw_fd()).unwrap();
        w.write_all(b"hello").unwrap();
        drop(w);
        let stop = AtomicBool::new(false);
        let mut got = Vec::new();
        assert_eq!(
            read_loop(&r, &stop, |b| got.extend_from_slice(b)),
            ReadEnd::Eof
        );
        assert_eq!(got, b"hello");
    }

    /// 对端还开着（后台程序握着终端）、没有数据也没有 EOF：读线程要能被停止。
    #[test]
    fn reader_blocked_on_an_open_but_silent_peer_stops_when_asked() {
        let (r, _w_still_open) = pipe();
        set_nonblocking(r.as_raw_fd()).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let t = {
            let stop = stop.clone();
            std::thread::spawn(move || read_loop(&r, &stop, |_| {}))
        };
        std::thread::sleep(Duration::from_millis(250));
        assert!(!t.is_finished(), "没有数据没有 EOF：应当还在等");
        let t0 = Instant::now();
        stop.store(true, Relaxed);
        assert_eq!(t.join().unwrap(), ReadEnd::Stopped);
        assert!(
            t0.elapsed() < Duration::from_millis(1000),
            "{:?}",
            t0.elapsed()
        );
    }

    /// 管道写满、没人读：写线程卡在写上，停止后要在一轮之内结束，并且把没写的块的记账清零。
    #[test]
    fn writer_blocked_on_a_full_pipe_stops_and_settles_its_accounting() {
        let (_r_never_read, w) = pipe();
        set_nonblocking(w.as_raw_fd()).unwrap();
        let (tx, rx) = mpsc::sync_channel::<Vec<u8>>(16);
        let queued = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let t = {
            let (stop, queued) = (stop.clone(), queued.clone());
            std::thread::spawn(move || write_loop(w, rx, &stop, &queued))
        };
        // 排 5 块，每块 256 KiB（管道缓冲通常只有 64 KiB）：第一块写到一半就堵住
        for _ in 0..5 {
            queued.fetch_add(256 * 1024, Relaxed);
            tx.try_send(vec![1u8; 256 * 1024]).unwrap();
        }
        std::thread::sleep(Duration::from_millis(250));
        assert!(!t.is_finished(), "写不动：应当还卡着");
        assert!(
            queued.load(Relaxed) >= 4 * 256 * 1024,
            "{}",
            queued.load(Relaxed)
        );
        let t0 = Instant::now();
        stop.store(true, Relaxed);
        t.join().unwrap();
        assert!(
            t0.elapsed() < Duration::from_millis(1000),
            "{:?}",
            t0.elapsed()
        );
        assert_eq!(queued.load(Relaxed), 0, "收尾时没写的块也要把记账还回去");
        // 写线程已经结束：之后再排会因为通道断开而失败，由调用方回滚
        assert!(tx.try_send(vec![1]).is_err());
    }

    #[test]
    fn writer_accounts_every_chunk_it_writes() {
        let (r, w) = pipe();
        set_nonblocking(w.as_raw_fd()).unwrap();
        let (tx, rx) = mpsc::sync_channel::<Vec<u8>>(16);
        let queued = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let t = {
            let (stop, queued) = (stop.clone(), queued.clone());
            std::thread::spawn(move || write_loop(w, rx, &stop, &queued))
        };
        for i in 0..10u8 {
            queued.fetch_add(100, Relaxed);
            tx.send(vec![i; 100]).unwrap();
        }
        // 全部读走
        let mut r = r;
        let mut got = Vec::new();
        let mut buf = [0u8; 4096];
        use std::io::Read;
        while got.len() < 1000 {
            match r.read(&mut buf) {
                Ok(n) => got.extend_from_slice(&buf[..n]),
                Err(e) => panic!("{e}"),
            }
        }
        assert_eq!(got.len(), 1000);
        for i in 0..10u8 {
            assert!(
                got[i as usize * 100..(i as usize + 1) * 100]
                    .iter()
                    .all(|b| *b == i),
                "第 {i} 块没有按入队顺序写出"
            );
        }
        let t0 = Instant::now();
        while queued.load(Relaxed) != 0 {
            assert!(
                t0.elapsed() < Duration::from_secs(2),
                "记账没有归零：{}",
                queued.load(Relaxed)
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        drop(tx);
        t.join().unwrap();
    }

    /// 饱和减的下限（入队回滚与写线程收尾清零的真实交错见 `session::tests::queued_bytes_never_underflow…`）。
    #[test]
    fn saturating_subtraction_floors_at_zero() {
        let q = AtomicUsize::new(5);
        sub_saturating(&q, 100);
        assert_eq!(q.load(Relaxed), 0);
        sub_saturating(&q, 1);
        assert_eq!(q.load(Relaxed), 0);
    }

    #[test]
    fn write_all_gives_up_on_stop_instead_of_blocking_forever() {
        let (_r, w) = pipe();
        set_nonblocking(w.as_raw_fd()).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let t = {
            let stop = stop.clone();
            std::thread::spawn(move || {
                write_all_cancellable(&w, &vec![0u8; 4 * 1024 * 1024], &stop)
            })
        };
        std::thread::sleep(Duration::from_millis(250));
        assert!(!t.is_finished());
        stop.store(true, Relaxed);
        let e = t.join().unwrap().unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::TimedOut);
    }
}
