//! 语法高亮：用 Sublime 语法定义（syntect + bat 的扩展语法集）把代码切成“类别”（关键字、字符串、注释…），
//! 不带具体颜色。颜色由各界面自己映射：桌面界面用真彩色，控制台界面用 16 色，所以 8 色的 Linux 终端上也能用。
//!
//! 代价：纯 Rust 的正则引擎在 debug 构建里很慢，所以只处理前 [`MAX_LINES`] 行、跳过超长行，并且总是在后台线程里跑。

use std::{ops::Range, sync::OnceLock};
use syntect::parsing::{ParseState, Scope, ScopeStack, SyntaxReference, SyntaxSet};

/// 只高亮前这么多行；再长的文件后面按纯文本显示。
pub const MAX_LINES: usize = 6000;
/// 超过这个长度的行（压缩过的 JS、数据行）不解析，避免正则回溯拖垮。
const MAX_LINE_BYTES: usize = 2000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Class {
    Plain,
    Comment,
    String,
    Number,
    /// `true`、`null`、常量
    Constant,
    Keyword,
    /// 类型、类名、标签的属性名
    Type,
    Function,
    Operator,
    /// Markdown 标题
    Heading,
}

/// 一行里非 `Plain` 的一段：`start..end` 是行内的字节范围，已对齐字符边界。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Run {
    pub class: Class,
    pub start: u32,
    pub end: u32,
}

struct Scopes {
    comment: Scope,
    string: Scope,
    number: Scope,
    constant: Scope,
    keyword_op: Scope,
    keyword: Scope,
    storage: Scope,
    function: [Scope; 4],
    tag: Scope,
    types: [Scope; 5],
    attr: Scope,
    heading: Scope,
    raw: Scope,
    link: Scope,
}

fn scopes() -> &'static Scopes {
    static S: OnceLock<Scopes> = OnceLock::new();
    S.get_or_init(|| {
        let s = |n: &str| Scope::new(n).expect("valid scope");
        Scopes {
            comment: s("comment"),
            string: s("string"),
            number: s("constant.numeric"),
            constant: s("constant"),
            keyword_op: s("keyword.operator"),
            keyword: s("keyword"),
            storage: s("storage"),
            function: [s("entity.name.function"), s("support.function"), s("variable.function"), s("meta.function-call")],
            tag: s("entity.name.tag"),
            types: [s("entity.name"), s("support.type"), s("support.class"), s("entity.other.inherited-class"), s("storage.type.class")],
            attr: s("entity.other.attribute-name"),
            heading: s("markup.heading"),
            raw: s("markup.raw"),
            link: s("markup.underline.link"),
        }
    })
}

fn classify(stack: &[Scope]) -> Class {
    let c = scopes();
    // 从最内层往外找第一个认识的作用域：字符串里的标点仍算字符串
    for sc in stack.iter().rev() {
        let is = |p: &Scope| p.is_prefix_of(*sc);
        if is(&c.comment) {
            return Class::Comment;
        }
        if is(&c.string) || is(&c.raw) {
            return Class::String;
        }
        if is(&c.number) {
            return Class::Number;
        }
        if is(&c.constant) {
            return Class::Constant;
        }
        if is(&c.heading) {
            return Class::Heading;
        }
        if is(&c.keyword_op) {
            return Class::Operator;
        }
        if is(&c.keyword) || is(&c.storage) && !is(&c.types[4]) || is(&c.tag) {
            return Class::Keyword;
        }
        if c.function.iter().any(is) || is(&c.link) {
            return Class::Function;
        }
        if c.types.iter().any(is) || is(&c.attr) {
            return Class::Type;
        }
    }
    Class::Plain
}

fn syntaxes() -> &'static SyntaxSet {
    static S: OnceLock<SyntaxSet> = OnceLock::new();
    S.get_or_init(two_face::syntax::extra_newlines)
}

/// 按文件名找语法：先试整个文件名（`Makefile`、`Dockerfile`），再试扩展名。
fn find_syntax(rel: &str) -> Option<&'static SyntaxReference> {
    let ss = syntaxes();
    let name = rel.rsplit('/').next().unwrap_or(rel);
    let ext = name.rsplit_once('.').map(|(_, e)| e);
    let alias = match ext {
        Some("tsx" | "mts" | "cts") => Some("ts"),
        Some("jsx" | "mjs" | "cjs") => Some("js"),
        Some("lock") if name == "Cargo.lock" => Some("toml"),
        Some("zsh") => Some("sh"),
        _ => None,
    };
    [Some(name), alias, ext].into_iter().flatten().find_map(|e| ss.find_syntax_by_extension(e)).filter(|s| s.name != "Plain Text")
}

/// 这个文件名对应的语言名（状态栏显示，如 `Rust`、`Python`）；没有语法返回 `None`。
pub fn language_name(rel: &str) -> Option<&'static str> {
    find_syntax(rel).map(|s| s.name.as_str())
}

/// 这个文件名有没有高亮语法。
pub fn supported(rel: &str) -> bool {
    find_syntax(rel).is_some()
}

fn is_diff_meta(l: &str) -> bool {
    l.starts_with("diff ") || l.starts_with("index ") || l.starts_with("--- ") || l.starts_with("+++ ") || l.starts_with("\\ ")
}

/// 高亮 `lines`（已去掉换行、tab 已展开）。`diff` 为真时 `lines` 是 `git diff` 的输出：
/// 去掉每行第一列的 `+`/`-`/空格后按文件语法高亮，文件头与 `@@` 行不处理，每个 `@@` 重置解析状态。
/// 没有对应语法时返回 `None`。结果比 `lines` 短时，后面的行按纯文本显示。
pub fn highlight(rel: &str, lines: &[String], diff: bool) -> Option<Vec<Vec<Run>>> {
    let syntax = find_syntax(rel)?;
    let ss = syntaxes();
    let mut state = ParseState::new(syntax);
    let mut stack = ScopeStack::new();
    let mut out: Vec<Vec<Run>> = Vec::with_capacity(lines.len().min(MAX_LINES));
    for line in lines.iter().take(MAX_LINES) {
        let (body, shift) = if diff {
            if line.starts_with("@@") {
                state = ParseState::new(syntax);
                stack = ScopeStack::new();
                out.push(vec![]);
                continue;
            }
            if line.is_empty() || is_diff_meta(line) {
                out.push(vec![]);
                continue;
            }
            (&line[1..], 1u32) // 第一列是 ASCII 的 + - 空格
        } else {
            (line.as_str(), 0)
        };
        if body.len() > MAX_LINE_BYTES {
            out.push(vec![]);
            continue;
        }
        let text = format!("{body}\n");
        let Ok(ops) = state.parse_line(&text, ss) else {
            out.push(vec![]);
            continue;
        };
        let mut runs: Vec<Run> = Vec::new();
        let mut emit = |range: Range<usize>, stack: &ScopeStack| {
            let end = range.end.min(body.len());
            if range.start >= end {
                return;
            }
            let class = classify(stack.as_slice());
            if class == Class::Plain {
                return;
            }
            let (s, e) = (range.start as u32 + shift, end as u32 + shift);
            match runs.last_mut() {
                Some(last) if last.class == class && last.end == s => last.end = e,
                _ => runs.push(Run { class, start: s, end: e }),
            }
        };
        let mut last = 0;
        for (pos, op) in &ops {
            emit(last..*pos, &stack);
            let _ = stack.apply(op);
            last = *pos;
        }
        emit(last..text.len(), &stack);
        out.push(runs);
    }
    Some(out)
}

/// 把一行按 `runs` 切成连续的 (类别, 文本) 段，空隙是 `Plain`。两个界面都用它来绘制。
pub fn segments<'a>(line: &'a str, runs: &[Run]) -> Vec<(Class, &'a str)> {
    let mut out = Vec::with_capacity(runs.len() * 2 + 1);
    let mut at = 0usize;
    for r in runs {
        let (s, e) = (r.start as usize, (r.end as usize).min(line.len()));
        if s < at || s >= e || !line.is_char_boundary(s) || !line.is_char_boundary(e) {
            continue; // 偏移不合法（行在高亮期间被改了）：跳过这一段，宁可少着色
        }
        if s > at {
            out.push((Class::Plain, &line[at..s]));
        }
        out.push((r.class, &line[s..e]));
        at = e;
    }
    if at < line.len() {
        out.push((Class::Plain, &line[at..]));
    }
    if out.is_empty() {
        out.push((Class::Plain, line));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(s: &str) -> Vec<String> {
        s.lines().map(str::to_string).collect()
    }

    fn classes(line: &str, runs: &[Run]) -> Vec<(Class, String)> {
        segments(line, runs).into_iter().filter(|(c, _)| *c != Class::Plain).map(|(c, t)| (c, t.to_string())).collect()
    }

    #[test]
    fn common_project_files_have_a_syntax() {
        for f in ["src/main.rs", "Cargo.toml", "Cargo.lock", "a.ts", "b.tsx", "c.js", "d.yaml", "e.yml", "f.dart", "g.sh", "h.py", "i.md", "j.json", "k.kt", "l.swift", "m.go", "n.html", "o.css", "Makefile", "Dockerfile", "p.c", "q.cpp", "r.java", "s.sql", ".gitignore"] {
            assert!(supported(f), "{f} 没有语法");
        }
        assert!(!supported("data.bin") && !supported("noext") && !supported("notes.txt"));
    }

    #[test]
    fn language_names_for_the_status_bar() {
        assert_eq!(language_name("src/main.rs"), Some("Rust"));
        assert_eq!(language_name("a.py"), Some("Python"));
        assert_eq!(language_name("Cargo.toml"), Some("TOML"));
        assert_eq!(language_name("notes.txt"), None);
    }

    #[test]
    fn rust_tokens_get_the_expected_classes() {
        let src = lines("// note\nfn main() {\n    let s = \"hi\"; let n = 42;\n}");
        let h = highlight("a.rs", &src, false).unwrap();
        assert!(classes(&src[0], &h[0]).iter().all(|(c, _)| *c == Class::Comment), "整行注释");
        let l1 = classes(&src[1], &h[1]);
        assert!(l1.contains(&(Class::Keyword, "fn".into())), "{l1:?}");
        assert!(l1.iter().any(|(c, t)| *c == Class::Function && t == "main"), "{l1:?}");
        let l2 = classes(&src[2], &h[2]);
        assert!(l2.contains(&(Class::Keyword, "let".into())) && l2.contains(&(Class::Number, "42".into())), "{l2:?}");
        assert!(l2.iter().any(|(c, t)| *c == Class::String && t.contains("hi")), "{l2:?}");
        // 每段偏移都落在字符边界且不越界，拼回去等于原文
        for (l, r) in src.iter().zip(&h) {
            assert_eq!(segments(l, r).iter().map(|(_, t)| *t).collect::<String>(), *l);
        }
    }

    #[test]
    fn multiline_state_carries_across_lines_and_non_ascii_is_safe() {
        let src = lines("/* 注释开始\n   还在注释里 */\nlet 名字 = \"中文\";");
        let h = highlight("a.js", &src, false).unwrap();
        assert!(classes(&src[1], &h[1]).iter().any(|(c, _)| *c == Class::Comment), "块注释跨行");
        for (l, r) in src.iter().zip(&h) {
            assert_eq!(segments(l, r).iter().map(|(_, t)| *t).collect::<String>(), *l);
        }
    }

    #[test]
    fn toml_and_yaml_and_markdown_work() {
        let t = lines("[package]\nname = \"x\" # c\nn = 3");
        let h = highlight("Cargo.toml", &t, false).unwrap();
        assert!(classes(&t[1], &h[1]).iter().any(|(c, _)| *c == Class::String) && classes(&t[1], &h[1]).iter().any(|(c, _)| *c == Class::Comment));
        let m = lines("# 标题\n\ntext `code`");
        let h = highlight("a.md", &m, false).unwrap();
        assert!(classes(&m[0], &h[0]).iter().any(|(c, _)| *c == Class::Heading), "{:?}", classes(&m[0], &h[0]));
    }

    #[test]
    fn diff_lines_are_highlighted_with_the_column_shift_and_hunks_reset_state() {
        let d = lines("diff --git a/a.rs b/a.rs\nindex 1..2 100644\n--- a/a.rs\n+++ b/a.rs\n@@ -1,2 +1,3 @@ fn x\n fn main() {}\n+    let n = 7;\n-    let m = 1;");
        let h = highlight("a.rs", &d, true).unwrap();
        assert!(h[0].is_empty() && h[2].is_empty() && h[4].is_empty(), "文件头与 @@ 行不着色");
        let added = classes(&d[6], &h[6]);
        assert!(added.contains(&(Class::Number, "7".into())) && added.contains(&(Class::Keyword, "let".into())), "{added:?}");
        assert!(!added.iter().any(|(_, t)| t.starts_with('+')), "第一列的 + 不被当成代码");
        assert!(classes(&d[7], &h[7]).contains(&(Class::Number, "1".into())));
    }

    #[test]
    fn long_lines_and_huge_files_are_cut_off_not_hung() {
        let long = "x".repeat(MAX_LINE_BYTES + 1);
        let h = highlight("a.js", &[long.clone(), "var a = 1;".into()], false).unwrap();
        assert!(h[0].is_empty() && !h[1].is_empty());
        let many: Vec<String> = (0..MAX_LINES + 50).map(|_| String::new()).collect();
        assert_eq!(highlight("a.rs", &many, false).unwrap().len(), MAX_LINES);
        assert!(highlight("a.bin", &["x".into()], false).is_none());
    }

    /// 每种语言：(文件名, 一行代码, 应该被识别出的 (类别, 文本))。
    #[test]
    fn python_java_go_and_other_languages_really_get_colored() {
        let cases: &[(&str, &str, &[(Class, &str)])] = &[
            ("a.py", "def add(a, b): return a + 1  # sum", &[(Class::Keyword, "def"), (Class::Function, "add"), (Class::Number, "1"), (Class::Comment, "# sum")]),
            ("A.java", "public class A { String s = \"x\"; int n = 5; }", &[(Class::Keyword, "public"), (Class::Keyword, "class"), (Class::Number, "5")]),
            ("a.go", "func main() { x := \"hi\" // c", &[(Class::Keyword, "func"), (Class::Function, "main"), (Class::Comment, "// c")]),
            ("a.c", "int main() { return 0; }", &[(Class::Keyword, "return"), (Class::Number, "0")]),
            ("a.ts", "const x: number = 1;", &[(Class::Keyword, "const"), (Class::Number, "1")]),
            ("a.dart", "void main() { var s = 'hi'; }", &[(Class::Keyword, "void"), (Class::Keyword, "var")]),
            ("a.sh", "echo \"hi\" # c", &[(Class::Comment, "# c")]),
            ("a.json", "{\"k\": 1, \"b\": true}", &[(Class::Number, "1"), (Class::Constant, "true")]),
        ];
        for (file, code, want) in cases {
            let src = vec![code.to_string()];
            let h = highlight(file, &src, false).unwrap_or_else(|| panic!("{file} 没有语法"));
            let got = classes(&src[0], &h[0]);
            for (class, text) in *want {
                assert!(got.iter().any(|(c, t)| c == class && t.contains(text)), "{file}：没有识别出 {class:?} {text:?}，实际 {got:?}");
            }
        }
    }

    #[test]
    fn segments_ignore_invalid_runs() {
        let bad = [Run { class: Class::Keyword, start: 1, end: 99 }, Run { class: Class::String, start: 0, end: 1 }];
        let s = segments("中文", &bad);
        assert_eq!(s.iter().map(|(_, t)| *t).collect::<String>(), "中文", "非字符边界的偏移被忽略，不会 panic");
    }
}
