//! 中栏 Markdown 与 HTML 的专业级离线静态预览器（批次 3B）。
//!
//! 架构：
//! - Markdown 经 `pulldown-cmark`（完整 GFM：表格、任务框、删除线、脚注、内嵌 HTML、数学与 Mermaid 代码块）转为 HTML5；
//! - Markdown 内嵌 HTML 与 `.html`/`.htm` 文档均经 `ammonia` 白名单安全净化（剥离 `<script>`、`<iframe>`、`on*`、`javascript:` 等，保留排版/表格/SVG/内联样式）；
//! - 桌面端（macOS / Windows）通过 `wry` 原生子 WebView（WKWebView / WebView2）直接嵌入中栏预览区域，
//!   由自定义协议 `rdasset` 离线提供内置 Mermaid v11 引擎与项目内相对资源（图片/CSS/SVG），严格 CSP 零外部联网。

use eframe::egui::{self, Color32, Rect};
use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
use std::borrow::Cow;

#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
const MERMAID_JS: &[u8] = include_bytes!("../assets/mermaid.min.js");

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum DocViewMode {
    #[default]
    Source,
    Preview,
    Split,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DocKind {
    Markdown,
    Html,
    Image,
    Video,
    Audio,
    Pdf,
}

impl DocKind {
    /// 纯二进制媒体（图片/视频/音频/PDF）：打开即直接预览，无需源码视图（SVG 除外，SVG 可同时编辑源码）。
    pub fn is_media(self) -> bool {
        matches!(self, Self::Image | Self::Video | Self::Audio | Self::Pdf)
    }
}

pub fn doc_kind(rel: &str) -> Option<DocKind> {
    let lower = rel.to_lowercase();
    if lower.ends_with(".md") || lower.ends_with(".markdown") {
        Some(DocKind::Markdown)
    } else if lower.ends_with(".html") || lower.ends_with(".htm") {
        Some(DocKind::Html)
    } else if lower.ends_with(".pdf") {
        Some(DocKind::Pdf)
    } else if [
        ".png", ".jpg", ".jpeg", ".gif", ".webp", ".svg", ".bmp", ".ico", ".avif",
    ]
    .iter()
    .any(|ext| lower.ends_with(ext))
    {
        Some(DocKind::Image)
    } else if [".mp4", ".webm", ".mov", ".m4v", ".ogv", ".mkv"]
        .iter()
        .any(|ext| lower.ends_with(ext))
    {
        Some(DocKind::Video)
    } else if [
        ".mp3", ".wav", ".ogg", ".m4a", ".aac", ".flac", ".opus", ".weba",
    ]
    .iter()
    .any(|ext| lower.ends_with(ext))
    {
        Some(DocKind::Audio)
    } else {
        None
    }
}

pub(crate) fn percent_encode_path(rel: &str) -> String {
    let mut out = String::with_capacity(rel.len());
    for b in rel.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
fn percent_decode_path(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (
                (bytes[i + 1] as char).to_digit(16),
                (bytes[i + 2] as char).to_digit(16),
            ) {
                out.push(((hi << 4) | lo) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// 文档里引用到的项目内资源（图片、媒体），返回相对项目根的路径。远程项目要先把它们下载下来预览才看得到。
pub fn referenced_assets(doc_rel: &str, content: &str) -> Vec<String> {
    let dir = doc_rel.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
    let mut out = Vec::new();
    // Markdown 的 `](路径)` 与 HTML 的 `src="路径"`
    for (open, close) in [("](", ')'), ("src=\"", '"'), ("src='", '\'')] {
        for part in content.split(open).skip(1) {
            let Some(end) = part.find(close) else {
                continue;
            };
            let href = part[..end].split_whitespace().next().unwrap_or("");
            let href = href.split(['?', '#']).next().unwrap_or("");
            if href.is_empty() || href.contains(':') || href.starts_with('/') {
                continue;
            }
            let kind = doc_kind(href);
            // 文档里指向 PDF 的是链接而不是内嵌资源，不提前下载
            if !kind.is_some_and(|k| k.is_media() && k != DocKind::Pdf) {
                continue;
            }
            let mut parts: Vec<&str> = dir.split('/').filter(|c| !c.is_empty()).collect();
            let mut inside = true;
            for c in href.split('/') {
                match c {
                    "" | "." => {}
                    ".." => inside &= parts.pop().is_some(),
                    c => parts.push(c),
                }
            }
            let rel = parts.join("/");
            if inside && !out.contains(&rel) && out.len() < 50 {
                out.push(rel);
            }
        }
    }
    out
}

/// 解析文档内相对资源引用，拒绝越界路径（`..` 逃逸项目根目录）和远程 URL。
#[cfg(test)]
pub fn resolve_local_asset(
    project_dir: &Path,
    doc_rel: &str,
    href: &str,
) -> Result<String, &'static str> {
    let h = href.trim();
    if h.is_empty() {
        return Err(rd_workbench::lang::t("空路径", "Empty path"));
    }
    let low = h.to_lowercase();
    if low.starts_with("http://")
        || low.starts_with("https://")
        || low.starts_with("javascript:")
        || low.starts_with("data:")
    {
        return Err(rd_workbench::lang::t(
            "禁止外部或脚本资源",
            "External or script resources are blocked",
        ));
    }
    let base_dir = Path::new(doc_rel).parent().unwrap_or_else(|| Path::new(""));
    let joined = base_dir.join(h);
    let rel_str = joined.to_string_lossy().replace('\\', "/");
    match rd_host::files::safe_join(project_dir, &rel_str) {
        Ok(abs) if abs.exists() => Ok(rel_str),
        Ok(_) => Err(rd_workbench::lang::t("资源不存在", "Resource not found")),
        Err(_) => Err(rd_workbench::lang::t(
            "越界资源已拦截",
            "Resource outside the project blocked",
        )),
    }
}

fn html_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

/// 检测源码中是否包含脚本或动态事件属性（用于展示“仅显示静态内容”提示）。
pub fn contains_active_content(raw: &str) -> bool {
    let lower = raw.to_lowercase();
    lower.contains("<script")
        || lower.contains("javascript:")
        || lower.contains("onclick=")
        || lower.contains("onload=")
        || lower.contains("onerror=")
        || lower.contains("<iframe")
}

/// 构造 `ammonia` 安全净化器：保留完整 GFM、内嵌 HTML 排版/表格/折叠/SVG/样式，彻底移除脚本与事件。
fn build_sanitizer() -> ammonia::Builder<'static> {
    let mut b = ammonia::Builder::default();
    let extra_tags = [
        "div",
        "span",
        "section",
        "article",
        "header",
        "footer",
        "nav",
        "aside",
        "main",
        "figure",
        "figcaption",
        "details",
        "summary",
        "mark",
        "kbd",
        "ins",
        "del",
        "s",
        "sub",
        "sup",
        "input",
        "col",
        "colgroup",
        "svg",
        "g",
        "path",
        "rect",
        "circle",
        "ellipse",
        "line",
        "polyline",
        "polygon",
        "text",
        "tspan",
        "defs",
        "marker",
        "lineargradient",
        "radialgradient",
        "stop",
        "title",
        "style",
    ];
    b.rm_clean_content_tags(["style"]);
    b.add_tags(extra_tags);
    b.add_generic_attributes([
        "class", "id", "style", "title", "align", "valign", "width", "height", "dir",
    ]);
    b.add_tag_attributes("td", ["colspan", "rowspan", "align", "valign"]);
    b.add_tag_attributes("th", ["colspan", "rowspan", "align", "valign", "scope"]);
    b.add_tag_attributes("col", ["span", "width"]);
    b.add_tag_attributes("details", ["open"]);
    b.add_tag_attributes("input", ["type", "checked", "disabled"]);
    b.add_tag_attributes("img", ["src", "alt", "width", "height", "title"]);
    b.add_tag_attributes("a", ["href", "title", "name"]);
    b.add_tag_attributes(
        "svg",
        [
            "viewbox", "viewBox", "xmlns", "width", "height", "fill", "stroke",
        ],
    );
    b.add_tag_attributes(
        "path",
        [
            "d",
            "fill",
            "stroke",
            "stroke-width",
            "stroke-linecap",
            "stroke-linejoin",
            "transform",
        ],
    );
    b.add_tag_attributes(
        "rect",
        [
            "x",
            "y",
            "rx",
            "ry",
            "width",
            "height",
            "fill",
            "stroke",
            "stroke-width",
            "transform",
        ],
    );
    b.add_tag_attributes(
        "circle",
        ["cx", "cy", "r", "fill", "stroke", "stroke-width"],
    );
    b.add_tag_attributes(
        "ellipse",
        ["cx", "cy", "rx", "ry", "fill", "stroke", "stroke-width"],
    );
    b.add_tag_attributes(
        "line",
        [
            "x1",
            "y1",
            "x2",
            "y2",
            "stroke",
            "stroke-width",
            "stroke-dasharray",
        ],
    );
    b.add_tag_attributes("polyline", ["points", "fill", "stroke", "stroke-width"]);
    b.add_tag_attributes("polygon", ["points", "fill", "stroke", "stroke-width"]);
    b.add_tag_attributes(
        "text",
        ["x", "y", "dx", "dy", "text-anchor", "font-size", "fill"],
    );
    b.add_tag_attributes("g", ["fill", "stroke", "transform", "opacity"]);
    b.url_relative(ammonia::UrlRelative::PassThrough);
    let mut schemes = HashSet::new();
    schemes.insert("rdasset");
    schemes.insert("mailto");
    b.url_schemes(schemes);
    b
}

/// 围栏代码块 info string 里的语言名（```rust、```py title="x"、```{.ts}）；没有或没有对应语法时返回 `None`。
fn fence_language(info: &str) -> Option<String> {
    let token = info
        .split(|c: char| c.is_whitespace() || c == ',' || c == '{' || c == '}')
        .find(|w| !w.is_empty())?
        .trim_start_matches('.')
        .to_ascii_lowercase();
    rd_workbench::highlight::token_supported(&token).then_some(token)
}

/// 超过这么多行的代码块不上色（预览是整篇重新编译的，不能被一个超大代码块拖慢）。
const MAX_HIGHLIGHT_BLOCK_LINES: usize = 1500;

fn highlight_class_name(c: rd_workbench::highlight::Class) -> Option<&'static str> {
    use rd_workbench::highlight::Class;
    Some(match c {
        Class::Plain | Class::Operator => return None,
        Class::Comment => "hl-c",
        Class::String => "hl-s",
        Class::Number => "hl-n",
        Class::Constant => "hl-k",
        Class::Keyword | Class::Heading => "hl-kw",
        Class::Type => "hl-t",
        Class::Function => "hl-f",
        Class::Variable => "hl-v",
    })
}

/// 一个围栏代码块的 HTML：每个被认出的片段包一层 `<span class="hl-…">`，颜色在页面样式里按明暗主题给。
fn render_code_block(token: &str, code: &str) -> String {
    let code = code.strip_suffix('\n').unwrap_or(code);
    let lines: Vec<String> = code.split('\n').map(|l| l.replace('\t', "    ")).collect();
    let runs = if lines.len() <= MAX_HIGHLIGHT_BLOCK_LINES {
        rd_workbench::highlight::highlight_token(token, &lines)
    } else {
        None
    };
    let mut out = format!("<pre><code class=\"language-{}\">", html_escape(token));
    for (i, line) in lines.iter().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        let line_runs = runs
            .as_ref()
            .and_then(|r| r.get(i))
            .map_or(&[][..], |r| r.as_slice());
        for (class, seg) in rd_workbench::highlight::segments(line, line_runs) {
            match highlight_class_name(class) {
                Some(name) => {
                    out.push_str("<span class=\"");
                    out.push_str(name);
                    out.push_str("\">");
                    out.push_str(&html_escape(seg));
                    out.push_str("</span>");
                }
                None => out.push_str(&html_escape(seg)),
            }
        }
    }
    out.push_str("</code></pre>\n");
    out
}

/// 将 Markdown 转为净化后的 HTML 片段（支持完整 GFM、内嵌 HTML 与 Mermaid 代码块）。
/// 返回 `(html_body, has_mermaid, stripped_active)`。
pub fn compile_markdown_body(markdown: &str) -> (String, bool, bool) {
    let mut opts = Options::empty();
    opts.insert(Options::ENABLE_TABLES);
    opts.insert(Options::ENABLE_FOOTNOTES);
    opts.insert(Options::ENABLE_STRIKETHROUGH);
    opts.insert(Options::ENABLE_TASKLISTS);
    opts.insert(Options::ENABLE_HEADING_ATTRIBUTES);
    opts.insert(Options::ENABLE_MATH);

    let parser = Parser::new_ext(markdown, opts);
    let mut raw_html = String::with_capacity(markdown.len() * 2);
    let mut in_mermaid = false;
    let mut mermaid_buf = String::new();
    let mut code_lang: Option<String> = None;
    let mut code_buf = String::new();
    let mut has_mermaid = false;
    let mut has_raw_active_html = false;
    let mut buf_events: Vec<Event<'_>> = Vec::new();

    for ev in parser {
        match ev {
            Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(ref info)))
                if info
                    .split_whitespace()
                    .next()
                    .is_some_and(|l| l.eq_ignore_ascii_case("mermaid")) =>
            {
                if !buf_events.is_empty() {
                    pulldown_cmark::html::push_html(&mut raw_html, buf_events.drain(..));
                }
                in_mermaid = true;
                has_mermaid = true;
                mermaid_buf.clear();
            }
            Event::End(TagEnd::CodeBlock) if in_mermaid => {
                in_mermaid = false;
                raw_html.push_str("<div class=\"mermaid\">");
                raw_html.push_str(&html_escape(&mermaid_buf));
                raw_html.push_str("</div>\n");
                mermaid_buf.clear();
            }
            Event::Text(t) if in_mermaid => {
                mermaid_buf.push_str(&t);
            }
            Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(ref info)))
                if fence_language(info).is_some() =>
            {
                if !buf_events.is_empty() {
                    pulldown_cmark::html::push_html(&mut raw_html, buf_events.drain(..));
                }
                code_lang = fence_language(info);
                code_buf.clear();
            }
            Event::Text(t) if code_lang.is_some() => code_buf.push_str(&t),
            Event::End(TagEnd::CodeBlock) if code_lang.is_some() => {
                if let Some(token) = code_lang.take() {
                    raw_html.push_str(&render_code_block(&token, &code_buf));
                }
                code_buf.clear();
            }
            Event::Html(ref h) | Event::InlineHtml(ref h) => {
                if contains_active_content(h) {
                    has_raw_active_html = true;
                }
                buf_events.push(ev);
            }
            other => buf_events.push(other),
        }
    }
    if !buf_events.is_empty() {
        pulldown_cmark::html::push_html(&mut raw_html, buf_events.drain(..));
    }

    let cleaned = build_sanitizer().clean(&raw_html).to_string();
    (cleaned, has_mermaid, has_raw_active_html)
}

/// 将文档编译为可加载进嵌入式 WebView 的 HTML5 页面：
/// - `.html` / `.htm`：直接作为嵌入式浏览器页面原样预览（支持 JS、CSS、图表库与交互，本地相对资源走 `rdasset`）；
/// - `.md` / `.markdown`：经 `pulldown-cmark` + `ammonia` 安全渲染，内置 GitHub 双主题样式与离线 Mermaid v11。
pub fn build_preview_document(
    kind: DocKind,
    content: &str,
    doc_rel: &str,
    dark: bool,
    cjk: bool,
) -> String {
    if kind == DocKind::Html {
        return content.to_string();
    }
    if kind.is_media() {
        return build_media_document(kind, doc_rel, dark, cjk);
    }

    let (body_html, has_mermaid, has_active) = compile_markdown_body(content);

    let banner = if has_active {
        let msg = if cjk {
            "⚠ Markdown 内嵌脚本已禁用（仅显示静态内容）"
        } else {
            "⚠ Embedded scripts in Markdown are disabled (static preview only)"
        };
        format!("<div class=\"rd-banner\">{msg}</div>")
    } else {
        String::new()
    };

    let (bg, fg, muted, border, code_bg, quote_bg, link, banner_bg, banner_fg) = if dark {
        (
            "#18181b", "#e4e4e7", "#a1a1aa", "#2e3138", "#23262e", "#1f232b", "#60a5fa", "#3b2f14",
            "#facc15",
        )
    } else {
        (
            "#ffffff", "#1f2328", "#656d76", "#d0d7de", "#f6f8fa", "#f6f8fa", "#0969da", "#fff8c5",
            "#9a6700",
        )
    };
    // 与编辑器同一套颜色（接近 VS Code 的 Dark+ / Light+）
    let (hl_c, hl_s, hl_n, hl_k, hl_kw, hl_t, hl_f, hl_v) = if dark {
        (
            "#6a9955", "#ce9178", "#b5cea8", "#4fc1ff", "#569cd6", "#4ec9b0", "#dcdcaa", "#9cdcfe",
        )
    } else {
        (
            "#527767", "#a83f33", "#098658", "#0070c1", "#6445b8", "#146799", "#795e26", "#001080",
        )
    };
    let mermaid_theme = if dark { "dark" } else { "default" };
    let doc_key = html_escape(doc_rel);
    let mermaid_script = if has_mermaid {
        format!(
            r#"<script src="/__vendor__/mermaid.min.js"></script>
<script>
(function() {{
  if (typeof mermaid === 'undefined') return;
  mermaid.initialize({{
    startOnLoad: false,
    theme: '{mermaid_theme}',
    securityLevel: 'strict',
    flowchart: {{ useMaxWidth: true, htmlLabels: true }}
  }});
  mermaid.run({{ querySelector: '.mermaid' }}).catch(function(err) {{
    document.querySelectorAll('.mermaid').forEach(function(el) {{
      if (!el.querySelector('svg')) {{
        el.insertAdjacentHTML('beforeend', '<pre class="rd-err">Mermaid 渲染失败: ' + String(err) + '</pre>');
      }}
    }});
  }});
}})();
</script>"#
        )
    } else {
        String::new()
    };

    format!(
        r#"<!DOCTYPE html>
<html>
<head>
<meta charset="utf-8">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; img-src 'self' data: blob:; style-src 'self' 'unsafe-inline'; script-src 'self' 'unsafe-inline'; font-src 'self' data:;">
<style>
  :root {{ color-scheme: {scheme}; }}
  * {{ box-sizing: border-box; }}
  body {{
    margin: 0; padding: 18px 24px 48px;
    background: {bg}; color: {fg};
    font-family: -apple-system, BlinkMacSystemFont, "PingFang SC", "Microsoft YaHei", "Segoe UI", Roboto, Helvetica, Arial, sans-serif;
    font-size: 14px; line-height: 1.65;
    word-wrap: break-word;
  }}
  .rd-banner {{
    background: {banner_bg}; color: {banner_fg};
    border: 1px solid {border}; border-radius: 6px;
    padding: 8px 12px; margin-bottom: 14px; font-size: 12px;
  }}
  .rd-err {{
    color: #f87171; background: {code_bg}; padding: 8px; border-radius: 6px; font-size: 12px;
  }}
  h1, h2, h3, h4, h5, h6 {{ margin: 1.2em 0 0.6em; font-weight: 600; line-height: 1.3; }}
  h1 {{ font-size: 1.85em; padding-bottom: 0.3em; border-bottom: 1px solid {border}; }}
  h2 {{ font-size: 1.45em; padding-bottom: 0.25em; border-bottom: 1px solid {border}; }}
  h3 {{ font-size: 1.2em; }}
  a {{ color: {link}; text-decoration: none; }}
  a:hover {{ text-decoration: underline; }}
  p, ul, ol, blockquote, table, pre, details {{ margin: 0 0 12px; }}
  ul, ol {{ padding-left: 1.8em; }}
  li + li {{ margin-top: 4px; }}
  blockquote {{
    margin-left: 0; padding: 8px 14px;
    border-left: 4px solid {link}; background: {quote_bg}; color: {muted};
    border-radius: 0 6px 6px 0;
  }}
  code {{
    font-family: ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace;
    font-size: 0.9em; background: {code_bg}; padding: 2px 5px; border-radius: 4px;
  }}
  pre {{
    background: {code_bg}; padding: 12px 14px; border-radius: 8px;
    overflow-x: auto; border: 1px solid {border};
  }}
  pre code {{ background: transparent; padding: 0; font-size: 13px; }}
  .hl-c {{ color: {hl_c}; }} .hl-s {{ color: {hl_s}; }} .hl-n {{ color: {hl_n}; }} .hl-k {{ color: {hl_k}; }}
  .hl-kw {{ color: {hl_kw}; }} .hl-t {{ color: {hl_t}; }} .hl-f {{ color: {hl_f}; }} .hl-v {{ color: {hl_v}; }}
  table {{ border-collapse: collapse; width: 100%; display: block; overflow-x: auto; }}
  th, td {{ border: 1px solid {border}; padding: 6px 12px; text-align: left; }}
  th {{ background: {code_bg}; font-weight: 600; }}
  tr:nth-child(2n) td {{ background: {quote_bg}; }}
  hr {{ border: 0; border-top: 1px solid {border}; margin: 18px 0; }}
  img, svg {{ max-width: 100%; height: auto; border-radius: 4px; }}
  kbd {{
    display: inline-block; padding: 2px 6px; font-size: 11px;
    border: 1px solid {border}; border-radius: 4px; background: {code_bg};
  }}
  details {{ border: 1px solid {border}; border-radius: 6px; padding: 8px 12px; }}
  summary {{ cursor: pointer; font-weight: 600; }}
  .mermaid {{
    background: {code_bg}; border: 1px solid {border}; border-radius: 8px;
    padding: 14px; margin: 12px 0; text-align: center; overflow-x: auto;
  }}
</style>
</head>
<body>
{banner}
{body_html}
<script>
(function() {{
  var key = 'rd_scroll_' + '{doc_key}';
  var y = Number(sessionStorage.getItem(key) || '0');
  if (y > 0) window.scrollTo(0, y);
  window.addEventListener('scroll', function() {{
    sessionStorage.setItem(key, String(window.scrollY));
  }}, {{ passive: true }});
}})();
</script>
{mermaid_script}
</body>
</html>"#,
        scheme = if dark { "dark" } else { "light" },
    )
}

/// 生成图片 / 视频 / 音频的嵌入式原生预览页面（底层通过 `/__raw__/<rel>` 按 Range 流式读取本地文件）。
fn build_media_document(kind: DocKind, doc_rel: &str, dark: bool, cjk: bool) -> String {
    let (bg, card, fg, muted, border, check_a, check_b) = if dark {
        (
            "#18181b", "#22242c", "#e4e4e7", "#a1a1aa", "#2e3138", "#202228", "#282b33",
        )
    } else {
        (
            "#f4f5f7", "#ffffff", "#1f2328", "#656d76", "#d0d7de", "#f0f0f0", "#e2e2e2",
        )
    };
    let raw_url = format!("/__raw__/{}", percent_encode_path(doc_rel));
    let name = html_escape(doc_rel.rsplit('/').next().unwrap_or(doc_rel));
    let rel_esc = html_escape(doc_rel);
    let body = match kind {
        DocKind::Image => {
            let hint = if cjk {
                "点击图片切换 适应窗口 / 原始大小"
            } else {
                "Click image to toggle Fit / 100%"
            };
            format!(
                r#"<div class="stage img-stage"><img id="img" class="fit" src="{raw_url}" alt="{name}"></div>
<div class="meta"><span class="name">{name}</span><span id="dim"></span><span class="hint">{hint}</span></div>
<script>
var img = document.getElementById('img');
var dim = document.getElementById('dim');
img.addEventListener('load', function() {{ dim.textContent = img.naturalWidth + ' × ' + img.naturalHeight; }});
img.addEventListener('click', function() {{ img.classList.toggle('fit'); }});
</script>"#
            )
        }
        DocKind::Video => format!(
            r#"<div class="stage"><video controls playsinline preload="metadata" src="{raw_url}"></video></div>
<div class="meta"><span class="name">{name}</span><span class="hint">{rel_esc}</span></div>"#
        ),
        DocKind::Audio => format!(
            r#"<div class="stage"><div class="audio-card"><div class="audio-title">🎵 {name}</div><div class="audio-sub">{rel_esc}</div><audio controls preload="metadata" src="{raw_url}"></audio></div></div>"#
        ),
        // 只在文件还读不到时用到（远程项目正在下载）；读得到就直接交给系统的 PDF 阅读器
        DocKind::Pdf => {
            let hint = if cjk {
                "正在读取 PDF… 远程项目里超过 32 MB 的文件无法预览"
            } else {
                "Loading PDF… remote files over 32 MB can't be previewed"
            };
            format!(r#"<div class="stage">{hint}</div>"#)
        }
        _ => String::new(),
    };

    format!(
        r#"<!DOCTYPE html>
<html>
<head>
<meta charset="utf-8">
<style>
  :root {{ color-scheme: {scheme}; }}
  * {{ box-sizing: border-box; }}
  html, body {{
    margin: 0; padding: 0; width: 100%; height: 100%;
    background: {bg}; color: {fg};
    font-family: -apple-system, BlinkMacSystemFont, "PingFang SC", "Microsoft YaHei", sans-serif;
    display: flex; flex-direction: column;
  }}
  .stage {{
    flex: 1; min-height: 0; overflow: auto;
    display: flex; align-items: center; justify-content: center; padding: 16px;
  }}
  .img-stage {{
    background-image: linear-gradient(45deg, {check_a} 25%, transparent 25%),
      linear-gradient(-45deg, {check_a} 25%, transparent 25%),
      linear-gradient(45deg, transparent 75%, {check_a} 75%),
      linear-gradient(-45deg, transparent 75%, {check_a} 75%);
    background-size: 20px 20px;
    background-position: 0 0, 0 10px, 10px -10px, -10px 0px;
    background-color: {check_b};
  }}
  img {{ display: block; cursor: zoom-in; border-radius: 4px; box-shadow: 0 4px 20px rgba(0,0,0,0.25); }}
  img.fit {{ max-width: 100%; max-height: 100%; object-fit: contain; }}
  img:not(.fit) {{ cursor: zoom-out; max-width: none; max-height: none; }}
  video {{ max-width: 100%; max-height: 100%; border-radius: 8px; background: #000; box-shadow: 0 4px 20px rgba(0,0,0,0.35); }}
  .audio-card {{
    background: {card}; border: 1px solid {border}; border-radius: 12px;
    padding: 24px 28px; min-width: 320px; max-width: 520px; width: 85%;
    box-shadow: 0 4px 20px rgba(0,0,0,0.18); text-align: center;
  }}
  .audio-title {{ font-size: 16px; font-weight: 600; margin-bottom: 6px; word-break: break-all; }}
  .audio-sub {{ font-size: 12px; color: {muted}; margin-bottom: 18px; word-break: break-all; }}
  audio {{ width: 100%; }}
  .meta {{
    height: 32px; padding: 0 14px; border-top: 1px solid {border}; background: {card};
    display: flex; align-items: center; gap: 14px; font-size: 12px; color: {muted};
  }}
  .meta .name {{ color: {fg}; font-weight: 500; }}
  .meta .hint {{ margin-left: auto; }}
</style>
</head>
<body>
{body}
</body>
</html>"#,
        scheme = if dark { "dark" } else { "light" },
    )
}

/// 预览界面向宿主机 `App` 提交的本帧渲染请求（用于同步原生子 WebView 的位置、显隐与内容）。
#[derive(Clone, Debug)]
pub struct PreviewRequest {
    pub rect: Rect,
    pub kind: DocKind,
    pub doc_rel: String,
    pub project_dir: Option<PathBuf>,
    pub content: String,
    pub dark: bool,
    pub cjk: bool,
    /// 远程项目的资源缓存每多一个文件加一：变了就重新加载
    pub assets: u64,
}

/// 原生子窗口始终在 egui 之上，菜单、提示和弹窗（`egui::Window` 是 `Order::Middle`，例如终端的多行粘贴确认）
/// 与预览相交时都要避让，否则弹窗会被 WebView 盖住、点不到。
pub fn overlay_intersects(ctx: &egui::Context, rect: Rect) -> bool {
    ctx.memory(|m| {
        m.areas().visible_layer_ids().into_iter().any(|layer| {
            matches!(
                layer.order,
                egui::Order::Middle | egui::Order::Foreground | egui::Order::Tooltip
            ) && m
                .area_rect(layer.id)
                .is_some_and(|area| area.intersects(rect))
        })
    })
}

static PREVIEW_ERROR: std::sync::OnceLock<std::sync::Mutex<Option<String>>> =
    std::sync::OnceLock::new();

fn preview_error() -> Option<String> {
    PREVIEW_ERROR
        .get()
        .and_then(|m| m.lock().ok().and_then(|g| g.clone()))
}

fn set_preview_error(msg: impl Into<String>) {
    if let Ok(mut g) = PREVIEW_ERROR
        .get_or_init(|| std::sync::Mutex::new(None))
        .lock()
    {
        if g.is_none() {
            *g = Some(msg.into());
        }
    }
}

/// 在 `egui` 布局中占好预览区域：返回 `PreviewRequest`，由 WebPreview 在原位置绘制原生 WebView。
pub fn reserve_pane(
    ui: &mut egui::Ui,
    kind: DocKind,
    content: &str,
    project_dir: Option<PathBuf>,
    doc_rel: &str,
    cjk: bool,
) -> PreviewRequest {
    let dark = ui.visuals().dark_mode;
    let avail = ui.available_size();
    let (rect, _resp) = ui.allocate_exact_size(avail, egui::Sense::hover());
    // 给 WebView 尚未就绪/初始化失败的环境提供底色
    let bg = if dark {
        Color32::from_rgb(24, 24, 27)
    } else {
        Color32::WHITE
    };
    ui.painter().rect_filled(rect, 0.0, bg);
    if let Some(err) = preview_error() {
        let fg = if dark {
            Color32::from_rgb(218, 226, 240)
        } else {
            Color32::from_rgb(44, 57, 79)
        };
        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            rd_workbench::tf!("预览不可用：{err}\n请切回“源码”查看；Linux 需要 XWayland，Windows 需要 WebView2 Runtime", "Preview unavailable: {err}\nSwitch to Source view. Linux needs XWayland, Windows needs WebView2 Runtime"),
            egui::FontId::proportional(14.0),
            fg,
        );
    }
    PreviewRequest {
        rect,
        kind,
        doc_rel: doc_rel.to_string(),
        project_dir,
        content: content.to_string(),
        dark,
        cjk,
        assets: 0,
    }
}

#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
struct SharedBundle {
    html: String,
    project_dir: Option<PathBuf>,
    doc_rel: String,
}

/// 原生内嵌 WebView 控制器（macOS WKWebView / Windows WebView2），支持防抖刷新、滚动保持和浮层自动避让。
pub struct WebPreview {
    #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
    webview: Option<wry::WebView>,
    #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
    shared: Arc<Mutex<SharedBundle>>,
    last_bounds: Option<(i32, i32, u32, u32)>,
    visible: bool,
    version: u64,
    last_hash: u64,
    pending_hash: Option<(u64, Instant)>,
    pub init_error: Option<String>,
}

impl Default for WebPreview {
    fn default() -> Self {
        Self {
            #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
            webview: None,
            #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
            shared: Arc::new(Mutex::new(SharedBundle {
                html: String::new(),
                project_dir: None,
                doc_rel: String::new(),
            })),
            last_bounds: None,
            visible: false,
            version: 0,
            last_hash: 0,
            pending_hash: None,
            init_error: None,
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
fn mime_for(path: &str) -> &'static str {
    let lower = path.to_lowercase();
    if lower.ends_with(".html") || lower.ends_with(".htm") {
        "text/html; charset=utf-8"
    } else if lower.ends_with(".js") || lower.ends_with(".mjs") {
        "application/javascript; charset=utf-8"
    } else if lower.ends_with(".css") {
        "text/css; charset=utf-8"
    } else if lower.ends_with(".json") {
        "application/json; charset=utf-8"
    } else if lower.ends_with(".png") {
        "image/png"
    } else if lower.ends_with(".jpg") || lower.ends_with(".jpeg") {
        "image/jpeg"
    } else if lower.ends_with(".gif") {
        "image/gif"
    } else if lower.ends_with(".webp") {
        "image/webp"
    } else if lower.ends_with(".svg") {
        "image/svg+xml"
    } else if lower.ends_with(".bmp") {
        "image/bmp"
    } else if lower.ends_with(".ico") {
        "image/x-icon"
    } else if lower.ends_with(".avif") {
        "image/avif"
    } else if lower.ends_with(".pdf") {
        "application/pdf"
    } else if lower.ends_with(".mp4") || lower.ends_with(".m4v") {
        "video/mp4"
    } else if lower.ends_with(".webm") {
        "video/webm"
    } else if lower.ends_with(".mov") {
        "video/quicktime"
    } else if lower.ends_with(".ogv") {
        "video/ogg"
    } else if lower.ends_with(".mkv") {
        "video/x-matroska"
    } else if lower.ends_with(".mp3") {
        "audio/mpeg"
    } else if lower.ends_with(".wav") {
        "audio/wav"
    } else if lower.ends_with(".ogg") || lower.ends_with(".opus") {
        "audio/ogg"
    } else if lower.ends_with(".m4a") || lower.ends_with(".aac") {
        "audio/mp4"
    } else if lower.ends_with(".flac") {
        "audio/flac"
    } else if lower.ends_with(".weba") {
        "audio/webm"
    } else if lower.ends_with(".woff2") {
        "font/woff2"
    } else if lower.ends_with(".woff") {
        "font/woff"
    } else if lower.ends_with(".ttf") {
        "font/ttf"
    } else {
        "application/octet-stream"
    }
}

/// 按 HTTP Range（206 Partial Content）或完整文件（200 OK）返回本地项目文件，支持音视频拖拽进度条。
#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
fn serve_local_file(
    abs: &Path,
    rel: &str,
    range_header: Option<&str>,
) -> wry::http::Response<Cow<'static, [u8]>> {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut f) = std::fs::File::open(abs) else {
        return wry::http::Response::builder()
            .status(404)
            .body(Cow::Borrowed(&b"Not Found"[..]))
            .unwrap();
    };
    let Ok(meta) = f.metadata() else {
        return wry::http::Response::builder()
            .status(500)
            .body(Cow::Borrowed(&b"IO Error"[..]))
            .unwrap();
    };
    let total = meta.len();
    let mime = mime_for(rel);

    if let Some(rh) = range_header.and_then(|s| s.strip_prefix("bytes=")) {
        if let Some((a, b)) = rh.split_once('-') {
            let start = a.trim().parse::<u64>().unwrap_or(0);
            if start < total {
                const MAX_CHUNK: u64 = 2 * 1024 * 1024;
                let end = b
                    .trim()
                    .parse::<u64>()
                    .ok()
                    .map(|e| e.min(total - 1))
                    .unwrap_or_else(|| (start + MAX_CHUNK - 1).min(total - 1));
                if end >= start {
                    let len = (end - start + 1) as usize;
                    let mut buf = vec![0u8; len];
                    if f.seek(SeekFrom::Start(start)).is_ok() && f.read_exact(&mut buf).is_ok() {
                        return wry::http::Response::builder()
                            .status(206)
                            .header("Content-Type", mime)
                            .header("Accept-Ranges", "bytes")
                            .header("Content-Range", format!("bytes {start}-{end}/{total}"))
                            .header("Content-Length", len.to_string())
                            .body(Cow::Owned(buf))
                            .unwrap();
                    }
                }
            }
        }
    }

    let mut buf = Vec::new();
    if f.read_to_end(&mut buf).is_ok() {
        return wry::http::Response::builder()
            .status(200)
            .header("Content-Type", mime)
            .header("Accept-Ranges", "bytes")
            .header("Content-Length", buf.len().to_string())
            .body(Cow::Owned(buf))
            .unwrap();
    }
    wry::http::Response::builder()
        .status(500)
        .body(Cow::Borrowed(&b"IO Error"[..]))
        .unwrap()
}

/// PDF 要让 WebView 直接打开文件本身，系统阅读器才会接手；其余类型打开生成的页面。
fn preview_route(req: &PreviewRequest) -> &'static str {
    let readable = req.kind == DocKind::Pdf
        && req.project_dir.as_ref().is_some_and(|dir| {
            rd_host::files::safe_join(dir, &req.doc_rel).is_ok_and(|p| p.is_file())
        });
    if readable {
        "__raw__"
    } else {
        "__doc__"
    }
}

fn content_hash(req: &PreviewRequest) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    req.doc_rel.hash(&mut h);
    req.content.hash(&mut h);
    req.dark.hash(&mut h);
    req.assets.hash(&mut h);
    (req.kind as u8).hash(&mut h);
    h.finish()
}

/// Linux 下托盘和 WebKitGTK 都依赖 GTK，必须先初始化再创建任何 GTK 对象；
/// 重复调用安全（已初始化时直接返回）。
#[cfg(target_os = "linux")]
pub(crate) fn ensure_gtk() -> Result<(), String> {
    if gtk::is_initialized() {
        return Ok(());
    }
    gtk::init().map_err(|e| rd_workbench::tf!("GTK 初始化失败：{e}", "GTK init failed: {e}"))
}

/// Linux 下 GTK 需要与主事件循环共用线程：驱动一次非阻塞的 GTK 主迭代，
/// 让托盘菜单、WebView 的鼠标、键盘、定时器与脚本任务继续运行。每次不超过上限，避免被连续动画卡住。
#[cfg(target_os = "linux")]
pub(crate) fn pump_gtk() {
    if !gtk::is_initialized() {
        return;
    }
    for _ in 0..64 {
        if !gtk::main_iteration_do(false) {
            break;
        }
    }
}

impl WebPreview {
    pub fn hide(&mut self) {
        if self.visible {
            #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
            if let Some(wv) = &self.webview {
                let _ = wv.set_visible(false);
            }
            self.visible = false;
        }
    }

    pub fn sync(
        &mut self,
        frame: Option<&eframe::Frame>,
        req: Option<&PreviewRequest>,
        occluded: bool,
    ) {
        #[cfg(target_os = "linux")]
        pump_gtk();
        let Some(req) = req else {
            self.hide();
            return;
        };
        if occluded || req.rect.width() < 20.0 || req.rect.height() < 20.0 {
            self.hide();
            return;
        }

        #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
        {
            let Some(frame) = frame else { return };
            if std::env::var_os("RD_PREVIEW_UNAVAILABLE").is_some() {
                set_preview_error(rd_workbench::lang::t(
                    "当前桌面没有可用的 XWayland",
                    "No usable XWayland on this desktop",
                ));
                self.init_error = Some(
                    rd_workbench::lang::t(
                        "当前桌面没有可用的 XWayland",
                        "No usable XWayland on this desktop",
                    )
                    .into(),
                );
                return;
            }
            // 懒创建原生子 WebView
            if self.webview.is_none() && self.init_error.is_none() {
                // wry 在 Linux 上走 X11 + WebKitGTK，文档要求先初始化 GTK，否则首次创建就会 panic。
                #[cfg(target_os = "linux")]
                if let Err(e) = ensure_gtk() {
                    self.init_error = Some(rd_workbench::tf!(
                        "WebView 初始化失败：{e}",
                        "WebView init failed: {e}"
                    ));
                    return;
                }
                let shared = self.shared.clone();
                let builder = wry::WebViewBuilder::new()
                    .with_bounds(wry::Rect {
                        position: wry::dpi::LogicalPosition::new(
                            req.rect.min.x as f64,
                            req.rect.min.y as f64,
                        )
                        .into(),
                        size: wry::dpi::LogicalSize::new(
                            req.rect.width() as f64,
                            req.rect.height() as f64,
                        )
                        .into(),
                    })
                    .with_custom_protocol("rdasset".into(), move |_id, http_req| {
                        let raw_path = http_req.uri().path();
                        if raw_path == "/__vendor__/mermaid.min.js" {
                            return wry::http::Response::builder()
                                .status(200)
                                .header("Content-Type", "application/javascript; charset=utf-8")
                                .body(Cow::Borrowed(MERMAID_JS))
                                .unwrap();
                        }
                        let range_hdr = http_req
                            .headers()
                            .get("range")
                            .and_then(|v| v.to_str().ok())
                            .map(str::to_string);
                        let (html_opt, proj_dir, doc_rel) = {
                            let guard = shared.lock().unwrap();
                            (
                                guard.html.clone(),
                                guard.project_dir.clone(),
                                guard.doc_rel.clone(),
                            )
                        };
                        if let Some(sub) = raw_path.strip_prefix("/__raw__/") {
                            let decoded = percent_decode_path(sub);
                            if let Some(dir) = &proj_dir {
                                if let Ok(abs) = rd_host::files::safe_join(dir, &decoded) {
                                    return serve_local_file(&abs, &decoded, range_hdr.as_deref());
                                }
                            }
                            return wry::http::Response::builder()
                                .status(403)
                                .body(Cow::Borrowed(&b"Forbidden"[..]))
                                .unwrap();
                        }
                        if raw_path == "/__doc__" || raw_path.starts_with("/__doc__/") {
                            let sub = percent_decode_path(
                                raw_path.strip_prefix("/__doc__/").unwrap_or(""),
                            );
                            if sub.is_empty() || sub == doc_rel {
                                return wry::http::Response::builder()
                                    .status(200)
                                    .header("Content-Type", "text/html; charset=utf-8")
                                    .body(Cow::Owned(html_opt.into_bytes()))
                                    .unwrap();
                            }
                            if let Some(dir) = &proj_dir {
                                if let Ok(abs) = rd_host::files::safe_join(dir, &sub) {
                                    return serve_local_file(&abs, &sub, range_hdr.as_deref());
                                }
                            }
                        }
                        wry::http::Response::builder()
                            .status(403)
                            .body(Cow::Borrowed(&b"Forbidden"[..]))
                            .unwrap()
                    });

                match builder.build_as_child(frame) {
                    Ok(wv) => self.webview = Some(wv),
                    Err(e) => {
                        let msg = rd_workbench::tf!(
                            "WebView 初始化失败：{e}",
                            "WebView init failed: {e}"
                        );
                        set_preview_error(msg.clone());
                        self.init_error = Some(msg);
                        return;
                    }
                }
            }

            let Some(wv) = &self.webview else { return };

            // 同步几何区域
            let bounds = (
                req.rect.min.x.round() as i32,
                req.rect.min.y.round() as i32,
                req.rect.width().round().max(1.0) as u32,
                req.rect.height().round().max(1.0) as u32,
            );
            if self.last_bounds != Some(bounds) {
                let _ = wv.set_bounds(wry::Rect {
                    position: wry::dpi::LogicalPosition::new(bounds.0 as f64, bounds.1 as f64)
                        .into(),
                    size: wry::dpi::LogicalSize::new(bounds.2 as f64, bounds.3 as f64).into(),
                });
                self.last_bounds = Some(bounds);
            }

            // 防抖 250ms 刷新内容（首次立即刷新）
            let hash = content_hash(req);
            let should_reload = if self.version == 0 {
                true
            } else if hash != self.last_hash {
                match self.pending_hash {
                    Some((ph, at)) if ph == hash => at.elapsed() >= Duration::from_millis(250),
                    _ => {
                        self.pending_hash = Some((hash, Instant::now()));
                        false
                    }
                }
            } else {
                self.pending_hash = None;
                false
            };

            if should_reload {
                self.last_hash = hash;
                self.pending_hash = None;
                self.version += 1;
                let html =
                    build_preview_document(req.kind, &req.content, &req.doc_rel, req.dark, req.cjk);
                {
                    let mut g = self.shared.lock().unwrap();
                    g.html = html;
                    g.project_dir = req.project_dir.clone();
                    g.doc_rel = req.doc_rel.clone();
                }
                let enc_rel = percent_encode_path(&req.doc_rel);
                let origin = if cfg!(target_os = "windows") {
                    "http://rdasset.localhost"
                } else {
                    "rdasset://localhost"
                };
                let route = preview_route(req);
                let url = format!("{origin}/{route}/{enc_rel}?v={}", self.version);
                let _ = wv.load_url(&url);
            }

            if !self.visible {
                let _ = wv.set_visible(true);
                self.visible = true;
            }
            #[cfg(target_os = "linux")]
            pump_gtk();
        }
    }

    pub fn wants_fast_tick(&self) -> bool {
        self.pending_hash.is_some()
    }

    /// Linux 的 WebKitGTK 子 WebView 要跟着 egui 的帧循环跑，预览可见期间需要持续出帧；
    /// macOS / Windows 的原生 WebView 有自己的事件循环，不需要。
    pub fn wants_continuous_tick(&self) -> bool {
        cfg!(target_os = "linux") && self.visible
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_supports_embedded_html_tables_and_mermaid_safely() {
        let md = r#"# 架构设计

<details open><summary>展开表格</summary>
<table><tr><th>模块</th><th>说明</th></tr><tr><td>UI</td><td><b>桌面端</b></td></tr></table>
</details>

```mermaid
flowchart LR
  A[编辑] --> B[预览]
```

<script>alert('xss')</script>
<img src="arch.png" onclick="steal()">
"#;
        let (body, has_mermaid, has_active) = compile_markdown_body(md);
        assert!(has_mermaid);
        assert!(has_active);
        assert!(
            body.contains("<details open"),
            "应保留内嵌 HTML details: {body}"
        );
        assert!(body.contains("<table>"), "应保留内嵌 HTML 表格: {body}");
        assert!(
            body.contains("class=\"mermaid\""),
            "应生成 Mermaid 容器: {body}"
        );
        assert!(
            body.contains("flowchart LR"),
            "应保留 Mermaid 图表定义: {body}"
        );
        assert!(!body.contains("<script"), "必须剥离 script: {body}");
        assert!(!body.contains("onclick"), "必须剥离事件属性: {body}");
        assert!(!body.contains("alert("), "必须剥离脚本内容: {body}");

        let doc = build_preview_document(DocKind::Markdown, md, "docs/arch.md", true, true);
        assert!(doc.contains("/__vendor__/mermaid.min.js"));
        assert!(doc.contains("Markdown 内嵌脚本已禁用"));
        assert!(doc.contains("Content-Security-Policy"));

        // .html 文件以嵌入式浏览器模式原样渲染（允许脚本与交互）
        let raw_html = "<!DOCTYPE html><html><body><div id=\"app\"></div><script>console.log(1)</script></body></html>";
        let html_doc = build_preview_document(DocKind::Html, raw_html, "index.html", true, true);
        assert_eq!(html_doc, raw_html);
    }

    #[test]
    fn media_files_are_detected_and_render_native_players() {
        assert_eq!(doc_kind("docs/Paper.PDF"), Some(DocKind::Pdf));
        assert!(DocKind::Pdf.is_media());
        assert_eq!(doc_kind("assets/logo.png"), Some(DocKind::Image));
        assert_eq!(doc_kind("assets/icon.svg"), Some(DocKind::Image));
        assert_eq!(doc_kind("demo/clip.mp4"), Some(DocKind::Video));
        assert_eq!(doc_kind("demo/rec.mov"), Some(DocKind::Video));
        assert_eq!(doc_kind("audio/bgm.mp3"), Some(DocKind::Audio));
        assert_eq!(doc_kind("audio/voice.wav"), Some(DocKind::Audio));

        let img = build_preview_document(DocKind::Image, "", "a/中文 图.png", true, true);
        assert!(img.contains("<img ") && img.contains("/__raw__/a/"));
        let vid = build_preview_document(DocKind::Video, "", "demo/clip.mp4", true, true);
        assert!(vid.contains("<video controls") && vid.contains("/__raw__/demo/clip.mp4"));
        let aud = build_preview_document(DocKind::Audio, "", "audio/bgm.mp3", true, true);
        assert!(aud.contains("<audio controls") && aud.contains("/__raw__/audio/bgm.mp3"));
    }

    #[test]
    fn local_asset_rejects_remote_and_escape_paths() {
        let dir = std::env::temp_dir().join(format!("rd-preview-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("docs")).unwrap();
        std::fs::write(dir.join("docs/a.png"), b"png").unwrap();

        assert!(resolve_local_asset(&dir, "docs/readme.md", "a.png").is_ok());
        assert!(resolve_local_asset(&dir, "docs/readme.md", "https://example.com/a.png").is_err());
        assert!(resolve_local_asset(&dir, "docs/readme.md", "../../../etc/passwd").is_err());
        assert!(resolve_local_asset(&dir, "docs/readme.md", "missing.png").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fenced_code_blocks_are_syntax_highlighted_and_stay_escaped() {
        let md = "前文\n\n```rust\nfn main() {\n    let s = \"<b>&\"; // c\n}\n```\n\n```unknownlang\n<script>alert(1)</script>\n```\n\n```mermaid\ngraph TD; A-->B\n```\n\n后文";
        let (html, has_mermaid, _) = compile_markdown_body(md);
        assert!(html.contains("<code class=\"language-rust\">"), "{html}");
        assert!(html.contains("<span class=\"hl-kw\">fn</span>"), "{html}");
        assert!(
            html.contains("<span class=\"hl-s\">") && html.contains("&lt;b&gt;&amp;"),
            "字符串里的特殊字符要转义：{html}"
        );
        assert!(html.contains("<span class=\"hl-c\">// c</span>"), "{html}");
        // 不认识的语言不上色，脚本照旧被转义
        assert!(
            html.contains("&lt;script&gt;alert(1)&lt;/script&gt;") && !html.contains("<script>"),
            "{html}"
        );
        assert!(
            has_mermaid && html.contains("class=\"mermaid\""),
            "mermaid 不受影响：{html}"
        );
        // 前后文的顺序不乱
        let (a, b, c) = (
            html.find("前文").unwrap(),
            html.find("language-rust").unwrap(),
            html.find("后文").unwrap(),
        );
        assert!(a < b && b < c, "{html}");
        assert_eq!(fence_language("py title=\"x\"").as_deref(), Some("py"));
        assert_eq!(fence_language("{.ts}").as_deref(), Some("ts"));
        assert_eq!(fence_language("nonsense-lang"), None);
        assert_eq!(fence_language(""), None);
    }

    #[test]
    fn dialog_windows_over_the_preview_make_the_native_webview_step_aside() {
        let ctx = egui::Context::default();
        let pane = Rect::from_min_size(egui::pos2(300.0, 100.0), egui::vec2(600.0, 500.0));
        let run = |show: bool| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1000.0, 700.0),
                )),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                if show {
                    // 终端的“确认多行粘贴”就是这样的 egui::Window（Order::Middle）
                    egui::Window::new("确认多行粘贴")
                        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                        .show(ui.ctx(), |ui| {
                            ui.label("x");
                        });
                }
            });
            out.textures_delta.clear();
        };
        run(false);
        run(false);
        assert!(!overlay_intersects(&ctx, pane), "没有弹窗时不避让");
        run(true);
        run(true);
        assert!(
            overlay_intersects(&ctx, pane),
            "弹窗压在预览上时 WebView 必须避让"
        );
        let far = Rect::from_min_size(egui::pos2(0.0, 600.0), egui::vec2(100.0, 50.0));
        assert!(!overlay_intersects(&ctx, far), "弹窗没碰到的区域不避让");
    }

    #[test]
    fn pdf_opens_the_file_itself_once_it_is_readable() {
        let dir = std::env::temp_dir().join(format!("rd-pdf-route-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut req = PreviewRequest {
            rect: Rect::ZERO,
            kind: DocKind::Pdf,
            doc_rel: "a.pdf".into(),
            project_dir: Some(dir.clone()),
            content: String::new(),
            dark: false,
            cjk: false,
            assets: 0,
        };
        // 远程项目还没下载完：停在提示页
        assert_eq!(preview_route(&req), "__doc__");
        std::fs::write(dir.join("a.pdf"), b"%PDF-1.4").unwrap();
        assert_eq!(preview_route(&req), "__raw__");
        req.kind = DocKind::Image;
        assert_eq!(preview_route(&req), "__doc__");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_link_to_a_pdf_is_not_prefetched() {
        let got = referenced_assets("readme.md", "![a](a.png) [b](b.pdf)");
        assert_eq!(got, vec!["a.png".to_string()]);
    }
}
