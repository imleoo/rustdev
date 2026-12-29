//! 编辑器的缩进类按键：Tab、Shift+Tab、回车。纯文本函数，位置一律是字符下标（与 egui 的光标一致），
//! 界面只负责把按键和选区交进来、把结果写回。

/// 一次编辑的结果：新文本，以及新的选区（`start == end` 表示光标）。
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Edited {
    pub text: String,
    pub start: usize,
    pub end: usize,
}

/// 按文件现有缩进猜一级缩进：制表符行多于空格行用 `\t`，否则取最小的非零空格缩进（2、3、4、8），都不像就用 4 个空格。
pub fn indent_unit(text: &str) -> String {
    let (mut tabs, mut spaces, mut min_sp) = (0usize, 0usize, usize::MAX);
    for line in text.lines().take(2000) {
        if line.starts_with('\t') {
            tabs += 1;
        } else if line.starts_with(' ') {
            let n = line.chars().take_while(|c| *c == ' ').count();
            // 只有空格的行不算缩进
            if n < line.chars().count() {
                spaces += 1;
                min_sp = min_sp.min(n);
            }
        }
    }
    if tabs > spaces {
        "\t".into()
    } else if matches!(min_sp, 2 | 3 | 4 | 8) {
        " ".repeat(min_sp)
    } else {
        "    ".into()
    }
}

/// 格式化前光标在字符下标 `pos`，返回它在格式化后文本里的下标。格式化主要改空白，
/// 所以按“光标前有几个非空白字符”对位；光标原来在一段空白之后（行首缩进后）时也停在对应空白之后。
pub fn map_cursor(before: &str, after: &str, pos: usize) -> usize {
    let head: Vec<char> = before.chars().take(pos).collect();
    let solid = head.iter().filter(|c| !c.is_whitespace()).count();
    let past_space = head.last().is_some_and(|c| c.is_whitespace());
    let (mut seen, mut at) = (0, 0);
    for c in after.chars() {
        if seen == solid && !(past_space && c.is_whitespace()) {
            break;
        }
        seen += usize::from(!c.is_whitespace());
        at += 1;
    }
    at
}

fn line_start_of(chars: &[char], pos: usize) -> usize {
    chars[..pos.min(chars.len())]
        .iter()
        .rposition(|c| *c == '\n')
        .map_or(0, |i| i + 1)
}

fn closer_of(open: char) -> Option<char> {
    match open {
        '{' => Some('}'),
        '(' => Some(')'),
        '[' => Some(']'),
        _ => None,
    }
}

/// 回车：沿用当前行的缩进；光标前是 `{ ( [` 时多缩一级，且光标正好夹在一对括号之间时把右括号挪到下一行。
pub fn enter_key(text: &str, unit: &str, start: usize, end: usize) -> Edited {
    let chars: Vec<char> = text.chars().collect();
    let (s, e) = (
        start.min(end).min(chars.len()),
        start.max(end).min(chars.len()),
    );
    let ls = line_start_of(&chars, s);
    let indent: String = chars[ls..s]
        .iter()
        .take_while(|c| **c == ' ' || **c == '\t')
        .collect();
    let opener = chars[ls..s]
        .iter()
        .rev()
        .find(|c| !c.is_whitespace())
        .copied()
        .filter(|c| closer_of(*c).is_some());
    let between = opener
        .and_then(closer_of)
        .is_some_and(|close| chars.get(e) == Some(&close));
    let mut ins = format!("\n{indent}");
    if opener.is_some() {
        ins.push_str(unit);
    }
    let caret = s + ins.chars().count();
    if between {
        ins.push('\n');
        ins.push_str(&indent);
    }
    let mut out: String = chars[..s].iter().collect();
    out.push_str(&ins);
    out.extend(chars[e..].iter());
    Edited {
        text: out,
        start: caret,
        end: caret,
    }
}

/// Tab / Shift+Tab。
/// - 光标或单行选区按 Tab：补到下一个缩进位（制表符缩进时插入 `\t`），选中的文字被替换；
/// - 选区跨行，或 Shift+Tab：逐行缩进 / 反缩进，空行不缩进，选区跟着移动。
pub fn tab_key(text: &str, unit: &str, start: usize, end: usize, shift: bool) -> Edited {
    let chars: Vec<char> = text.chars().collect();
    let (s, e) = (
        start.min(end).min(chars.len()),
        start.max(end).min(chars.len()),
    );
    let multi = chars[s..e].contains(&'\n');
    if !shift && !multi {
        let col = s - line_start_of(&chars, s);
        let pad = if unit == "\t" {
            "\t".to_string()
        } else {
            let w = unit.chars().count().max(1);
            " ".repeat(w - col % w)
        };
        let mut out: String = chars[..s].iter().collect();
        out.push_str(&pad);
        out.extend(chars[e..].iter());
        let caret = s + pad.chars().count();
        return Edited {
            text: out,
            start: caret,
            end: caret,
        };
    }

    let lines: Vec<&[char]> = chars.split(|c| *c == '\n').collect();
    // 选区末尾落在某行行首时，那一行不算在内
    let pos_line = |p: usize| -> usize {
        let mut old = 0;
        for (i, l) in lines.iter().enumerate() {
            if p <= old + l.len() {
                return i;
            }
            old += l.len() + 1;
        }
        lines.len() - 1
    };
    let first = pos_line(s);
    let mut last = pos_line(e);
    if e > s && last > first && e == lines.iter().take(last).map(|l| l.len() + 1).sum::<usize>() {
        last -= 1;
    }
    let unit_chars: Vec<char> = unit.chars().collect();
    let mut out: Vec<char> =
        Vec::with_capacity(chars.len() + (last - first + 1) * unit_chars.len());
    let (mut new_s, mut new_e) = (s, e);
    let mut old_start = 0usize;
    for (i, l) in lines.iter().enumerate() {
        let new_start = out.len();
        let (line_out, delta): (Vec<char>, isize) = if i < first || i > last {
            (l.to_vec(), 0)
        } else if !shift {
            if l.iter().all(|c| c.is_whitespace()) {
                (l.to_vec(), 0)
            } else {
                let mut v = unit_chars.clone();
                v.extend_from_slice(l);
                (v, unit_chars.len() as isize)
            }
        } else {
            let remove = if l.first() == Some(&'\t') {
                1
            } else {
                l.iter()
                    .take(unit_chars.len().max(1))
                    .take_while(|c| **c == ' ')
                    .count()
            };
            (l[remove..].to_vec(), -(remove as isize))
        };
        for (p, np) in [(s, &mut new_s), (e, &mut new_e)] {
            if p >= old_start && p <= old_start + l.len() {
                let col = (p - old_start) as isize;
                *np = new_start + (col + delta).max(0) as usize;
            }
        }
        out.extend(line_out);
        if i + 1 < lines.len() {
            out.push('\n');
        }
        old_start += l.len() + 1;
    }
    Edited {
        text: out.into_iter().collect(),
        start: new_s,
        end: new_e,
    }
}

/// `text` 里所有匹配 `query` 的字节范围，从左到右、互不重叠。不区分大小写时按单个字符折叠，
/// 所以返回的范围总是落在原文的字符边界上。
pub fn find_matches(text: &str, query: &str, case_sensitive: bool) -> Vec<std::ops::Range<usize>> {
    if query.is_empty() {
        return Vec::new();
    }
    if case_sensitive {
        return text
            .match_indices(query)
            .map(|(i, m)| i..i + m.len())
            .collect();
    }
    let fold = |c: char| c.to_lowercase().next().unwrap_or(c);
    let needle: Vec<char> = query.chars().map(fold).collect();
    let mut out: Vec<std::ops::Range<usize>> = Vec::new();
    for (start, first) in text.char_indices() {
        if fold(first) != needle[0] || out.last().is_some_and(|m| start < m.end) {
            continue;
        }
        let mut rest = text[start..].chars();
        let mut len = 0;
        let whole = needle.iter().all(|&want| {
            rest.next().is_some_and(|c| {
                len += c.len_utf8();
                fold(c) == want
            })
        });
        if whole {
            out.push(start..start + len);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cursor_follows_the_same_character_across_reformatting() {
        let (a, b) = ("fn  a( ){let x=1;}", "fn a() {\n    let x = 1;\n}");
        let at = |s: &str, needle: &str| s.find(needle).unwrap();
        assert_eq!(map_cursor(a, b, at(a, "x=")), at(b, "x ="));
        assert_eq!(map_cursor(a, b, at(a, "=1") + 1), at(b, "= 1") + 1);
        assert_eq!(map_cursor(a, b, 0), 0);
        assert_eq!(map_cursor(a, b, a.len()), b.len());
        // 中文按字符计
        assert_eq!(map_cursor("中 =1", "中 = 1", 2), 2);
    }

    #[test]
    #[allow(clippy::single_range_in_vec_init)] // 期望值就是“只有一处匹配”
    fn find_matches_folds_case_on_character_boundaries_without_overlaps() {
        assert_eq!(find_matches("Ab aB ab", "ab", false), [0..2, 3..5, 6..8]);
        assert_eq!(find_matches("Ab aB ab", "ab", true), [6..8]);
        assert_eq!(find_matches("aaaa", "aa", false), [0..2, 2..4]);
        assert_eq!(find_matches("中文 ÉCOLE", "école", false), [7..13]);
        assert!(find_matches("abc", "", false).is_empty());
        assert!(find_matches("ab", "abc", false).is_empty());
    }

    fn caret(t: &str, u: &str, at: usize) -> Edited {
        enter_key(t, u, at, at)
    }

    #[test]
    fn unit_follows_the_file() {
        assert_eq!(indent_unit("fn a() {\n    x\n}\n"), "    ");
        assert_eq!(indent_unit("a:\n  b: 1\n  c:\n    d: 2\n"), "  ");
        assert_eq!(indent_unit("f() {\n\tx\n\ty\n}\n"), "\t");
        assert_eq!(
            indent_unit("no indent\nat all\n"),
            "    ",
            "没有线索用 4 空格"
        );
        assert_eq!(indent_unit("a\n     \nb\n"), "    ", "纯空格行不算缩进");
    }

    #[test]
    fn enter_keeps_indent_and_opens_a_level_after_brackets() {
        let e = caret("    let x = 1;", "    ", 14);
        assert_eq!((e.text.as_str(), e.start), ("    let x = 1;\n    ", 19));
        let e = caret("fn a() {", "    ", 8);
        assert_eq!(
            (e.text.as_str(), e.start),
            ("fn a() {\n    ", 13),
            "花括号后多缩一级"
        );
        let e = caret("fn a() {}", "    ", 8);
        assert_eq!(
            e.text, "fn a() {\n    \n}",
            "夹在一对花括号之间：右括号落到下一行"
        );
        assert_eq!(e.start, 13, "光标停在中间那行");
        let e = caret("\tif x {", "\t", 7);
        assert_eq!(e.text, "\tif x {\n\t\t", "制表符缩进");
        let e = enter_key("ab", "    ", 1, 1);
        assert_eq!(
            (e.text.as_str(), e.start),
            ("a\nb", 2),
            "光标在行中间，后半截带到新行"
        );
    }

    #[test]
    fn enter_replaces_the_selection() {
        let e = enter_key("  foo(bar)", "  ", 6, 9);
        assert_eq!(
            e.text, "  foo(\n    \n  )",
            "选中的 bar 被换行替换：中间行多缩一级，右括号回到原缩进"
        );
    }

    #[test]
    fn tab_at_caret_aligns_to_the_next_stop() {
        assert_eq!(tab_key("", "    ", 0, 0, false).text, "    ");
        let e = tab_key("ab", "    ", 2, 2, false);
        assert_eq!(
            (e.text.as_str(), e.start),
            ("ab  ", 4),
            "第 2 列补 2 个空格到 4 的倍数"
        );
        let e = tab_key("a", "\t", 1, 1, false);
        assert_eq!(e.text, "a\t");
        let e = tab_key("hello world", "    ", 0, 5, false);
        assert_eq!(
            e.text, "     world",
            "单行选区被 4 个空格替换（后面原有的空格保留），不是缩进整行"
        );
    }

    #[test]
    fn tab_on_multiple_lines_indents_each_and_keeps_selection() {
        let e = tab_key("a\nb\nc", "  ", 0, 5, false);
        assert_eq!((e.text.as_str(), e.start, e.end), ("  a\n  b\n  c", 2, 11));
        let e = tab_key("a\n\nc", "  ", 0, 4, false);
        assert_eq!(e.text, "  a\n\n  c", "空行不缩进");
        // 选区末尾正好在第三行行首：第三行不动
        let e = tab_key("a\nb\nc", "  ", 0, 4, false);
        assert_eq!(e.text, "  a\n  b\nc");
    }

    #[test]
    fn shift_tab_dedents_without_eating_content() {
        let e = tab_key("    a\n  b\nc", "    ", 0, 12, true);
        assert_eq!(e.text, "a\nb\nc", "不足一级只去掉现有的空格");
        let e = tab_key("\ta", "\t", 2, 2, true);
        assert_eq!((e.text.as_str(), e.start), ("a", 1), "光标在行内，跟着左移");
        let e = tab_key("  x", "    ", 1, 1, true);
        assert_eq!(
            (e.text.as_str(), e.start),
            ("x", 0),
            "光标落在被删的空格里时停在行首"
        );
        let e = tab_key("x", "    ", 1, 1, true);
        assert_eq!(e.text, "x", "没有缩进时什么也不做");
    }

    #[test]
    fn handles_chinese_text_by_char_index() {
        let e = tab_key("中文\n测试", "  ", 0, 5, false);
        assert_eq!(e.text, "  中文\n  测试");
        let e = enter_key("  你好{", "  ", 5, 5);
        assert_eq!(e.text, "  你好{\n    ");
    }
}
