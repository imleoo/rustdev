//! 界面语言。进程里只有一个界面，语言用全局开关：后台线程产生的提示也能取到。

use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    #[default]
    Zh,
    En,
}

impl Language {
    /// 实际是否显示中文：系统没有中文字体时只能用英文。
    pub fn use_zh(self, has_cjk_font: bool) -> bool {
        self == Language::Zh && has_cjk_font
    }
}

static ZH: AtomicBool = AtomicBool::new(true);

pub fn set_zh(zh: bool) {
    ZH.store(zh, Ordering::Relaxed);
}

pub fn zh() -> bool {
    ZH.load(Ordering::Relaxed)
}

pub fn t(zh_text: &'static str, en_text: &'static str) -> &'static str {
    if zh() {
        zh_text
    } else {
        en_text
    }
}

/// 宿主机给出的提示按当前语言显示。
pub fn render(text: &str) -> String {
    rd_core::msg::render(text, zh())
}

/// 同上，用于带上下文链的错误。
pub fn error(e: &anyhow::Error) -> String {
    render(&format!("{e:#}"))
}

/// 带参数的双语文案：两种语言各给一个 `format!` 模板，参数相同。
#[macro_export]
macro_rules! tf {
    ($zh:literal, $en:literal $(, $arg:expr)* $(,)?) => {
        if $crate::lang::zh() {
            format!($zh $(, $arg)*)
        } else {
            format!($en $(, $arg)*)
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chinese_needs_both_the_preference_and_a_font() {
        assert!(Language::Zh.use_zh(true));
        assert!(!Language::Zh.use_zh(false));
        assert!(!Language::En.use_zh(true));
    }
}
