//! 控制台里的简单文本编辑器：按字符定位的光标、基本的插入和删除。
//! 只做够用的事（改几行代码、改配置）；复杂的改动交给终端里的 AI 工具或 vim。

use unicode_width::UnicodeWidthStr;

pub struct TextBuffer {
    /// 按 `\n` 切开；文本以换行结尾时最后一项是空串，`to_text` 能原样还原
    pub lines: Vec<String>,
    pub row: usize,
    /// 字符下标（不是字节，也不是显示宽度）
    pub col: usize,
    pub top: usize,
    pub left: usize,
    pub dirty: bool,
    /// 每次修改内容加一；用来判断要不要通知高亮重算
    pub rev: u64,
}

fn byte_at(s: &str, col: usize) -> usize {
    s.char_indices().nth(col).map_or(s.len(), |(i, _)| i)
}

impl TextBuffer {
    pub fn from_text(text: &str) -> Self {
        Self {
            lines: text.split('\n').map(str::to_string).collect(),
            row: 0,
            col: 0,
            top: 0,
            left: 0,
            dirty: false,
            rev: 0,
        }
    }

    pub fn to_text(&self) -> String {
        self.lines.join("\n")
    }

    fn len(&self, row: usize) -> usize {
        self.lines[row].chars().count()
    }

    pub fn insert_char(&mut self, c: char) {
        let at = byte_at(&self.lines[self.row], self.col);
        self.lines[self.row].insert(at, c);
        self.col += 1;
        self.dirty = true;
        self.rev += 1;
    }

    /// 插入一段文本（粘贴）；`\r\n`、`\r` 都当换行。
    pub fn insert_str(&mut self, s: &str) {
        for c in s.replace("\r\n", "\n").replace('\r', "\n").chars() {
            if c == '\n' {
                self.enter();
            } else {
                self.insert_char(c);
            }
        }
    }

    pub fn enter(&mut self) {
        let at = byte_at(&self.lines[self.row], self.col);
        let rest = self.lines[self.row].split_off(at);
        self.lines.insert(self.row + 1, rest);
        self.row += 1;
        self.col = 0;
        self.dirty = true;
        self.rev += 1;
    }

    pub fn backspace(&mut self) {
        if self.col > 0 {
            let at = byte_at(&self.lines[self.row], self.col - 1);
            self.lines[self.row].remove(at);
            self.col -= 1;
            self.dirty = true;
            self.rev += 1;
        } else if self.row > 0 {
            let cur = self.lines.remove(self.row);
            self.row -= 1;
            self.col = self.len(self.row);
            self.lines[self.row].push_str(&cur);
            self.dirty = true;
            self.rev += 1;
        }
    }

    pub fn delete(&mut self) {
        if self.col < self.len(self.row) {
            let at = byte_at(&self.lines[self.row], self.col);
            self.lines[self.row].remove(at);
            self.dirty = true;
            self.rev += 1;
        } else if self.row + 1 < self.lines.len() {
            let next = self.lines.remove(self.row + 1);
            self.lines[self.row].push_str(&next);
            self.dirty = true;
            self.rev += 1;
        }
    }

    pub fn left(&mut self) {
        if self.col > 0 {
            self.col -= 1;
        } else if self.row > 0 {
            self.row -= 1;
            self.col = self.len(self.row);
        }
    }

    pub fn right(&mut self) {
        if self.col < self.len(self.row) {
            self.col += 1;
        } else if self.row + 1 < self.lines.len() {
            self.row += 1;
            self.col = 0;
        }
    }

    pub fn up(&mut self, n: usize) {
        self.row = self.row.saturating_sub(n);
        self.col = self.col.min(self.len(self.row));
    }

    pub fn down(&mut self, n: usize) {
        self.row = (self.row + n).min(self.lines.len() - 1);
        self.col = self.col.min(self.len(self.row));
    }

    pub fn home(&mut self) {
        self.col = 0;
    }

    pub fn end(&mut self) {
        self.col = self.len(self.row);
    }

    /// 让光标落在 `rows`×`cols` 的窗口里，返回光标在窗口内的显示列（按显示宽度，汉字占 2 列）。
    pub fn scroll_to_cursor(&mut self, rows: usize, cols: usize) -> usize {
        let rows = rows.max(1);
        if self.row < self.top {
            self.top = self.row;
        } else if self.row >= self.top + rows {
            self.top = self.row + 1 - rows;
        }
        if self.col < self.left {
            self.left = self.col;
        }
        loop {
            let line = &self.lines[self.row];
            let w = line
                .chars()
                .skip(self.left)
                .take(self.col - self.left)
                .collect::<String>()
                .width();
            if w < cols.max(1) || self.left >= self.col {
                return w;
            }
            self.left += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_round_trips_exactly_including_the_trailing_newline() {
        for t in ["", "a", "a\n", "a\nb\n", "\n\n", "中文\n行二"] {
            assert_eq!(TextBuffer::from_text(t).to_text(), t);
        }
    }

    #[test]
    fn typing_enter_and_deleting_across_lines_with_wide_characters() {
        let mut b = TextBuffer::from_text("ab\ncd\n");
        b.right();
        b.insert_char('中'); // a中b
        assert_eq!(b.lines[0], "a中b");
        b.enter();
        assert_eq!(
            (b.lines[0].as_str(), b.lines[1].as_str(), b.row, b.col),
            ("a中", "b", 1, 0)
        );
        b.backspace(); // 行首退格：并回上一行
        assert_eq!((b.lines[0].as_str(), b.row, b.col), ("a中b", 0, 2));
        b.end();
        b.delete(); // 行尾删除：并入下一行
        assert_eq!(b.lines[0], "a中bcd");
        assert!(b.dirty);
        b.insert_str("x\r\ny");
        assert_eq!(b.to_text(), "a中bx\nycd\n");
    }

    #[test]
    fn cursor_moves_wrap_and_clamp() {
        let mut b = TextBuffer::from_text("abc\nd");
        b.end();
        b.right();
        assert_eq!((b.row, b.col), (1, 0));
        b.left();
        assert_eq!((b.row, b.col), (0, 3));
        b.down(5);
        assert_eq!((b.row, b.col), (1, 1), "列被夹到短行的末尾");
        b.up(9);
        assert_eq!(b.row, 0);
        let mut e = TextBuffer::from_text("");
        e.backspace();
        e.delete();
        e.left();
        e.up(1);
        assert_eq!(e.to_text(), "");
        assert!(!e.dirty, "什么都没删掉就不算修改");
    }

    #[test]
    fn scrolling_keeps_the_cursor_visible_using_display_width() {
        let mut b = TextBuffer::from_text(&"中".repeat(30));
        b.end();
        let x = b.scroll_to_cursor(5, 20);
        assert!(
            x < 20 && b.left > 0,
            "横向滚动后光标在窗口内：{x} left={}",
            b.left
        );
        let mut v = TextBuffer::from_text(&"x\n".repeat(50));
        v.down(40);
        v.scroll_to_cursor(10, 80);
        assert!(v.top <= 40 && 40 < v.top + 10);
    }
}
