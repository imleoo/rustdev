//! 自适应布局规则：窗口（桌面界面按点，控制台界面按字符列）多宽时同时显示哪几个面板。
//! 两个界面共用这一份规则，窗口拖窄或 SSH 终端换了大小，界面都按同样的方式收起面板。
//!
//! | 模式 | 显示 |
//! |---|---|
//! | 宽 | 文件 \| 查看 \| 终端，三栏 |
//! | 中 | 相邻两栏：焦点在文件时是 文件 \| 查看，否则是 查看 \| 终端 |
//! | 窄 | 只显示焦点所在的一栏，用切换条换栏 |

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Pane {
    /// 左：文件树 / 源代码管理
    Explorer,
    /// 中：文件与 diff
    Viewer,
    /// 右：AI 工具与终端
    Terminal,
}

impl Pane {
    pub const ALL: [Pane; 3] = [Pane::Explorer, Pane::Viewer, Pane::Terminal];

    pub fn next(self) -> Pane {
        match self {
            Pane::Explorer => Pane::Viewer,
            Pane::Viewer => Pane::Terminal,
            Pane::Terminal => Pane::Explorer,
        }
    }

    pub fn prev(self) -> Pane {
        match self {
            Pane::Explorer => Pane::Terminal,
            Pane::Viewer => Pane::Explorer,
            Pane::Terminal => Pane::Viewer,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Wide,
    Medium,
    Narrow,
}

/// 两个界面各自的阈值（单位不同：点或字符列）。
#[derive(Clone, Copy, Debug)]
pub struct Breakpoints {
    /// 不小于它：三栏
    pub wide: f32,
    /// 不小于它：两栏；再小就是单栏
    pub medium: f32,
}

pub const GUI_BREAKPOINTS: Breakpoints = Breakpoints {
    wide: 1100.0,
    medium: 720.0,
};
pub const TUI_BREAKPOINTS: Breakpoints = Breakpoints {
    wide: 150.0,
    medium: 90.0,
};

pub fn mode(width: f32, bp: Breakpoints) -> Mode {
    if width >= bp.wide {
        Mode::Wide
    } else if width >= bp.medium {
        Mode::Medium
    } else {
        Mode::Narrow
    }
}

/// 当前要显示的面板，按从左到右的顺序。
pub fn visible(mode: Mode, focus: Pane) -> Vec<Pane> {
    match mode {
        Mode::Wide => Pane::ALL.to_vec(),
        Mode::Medium => match focus {
            Pane::Explorer => vec![Pane::Explorer, Pane::Viewer],
            Pane::Viewer | Pane::Terminal => vec![Pane::Viewer, Pane::Terminal],
        },
        Mode::Narrow => vec![focus],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn width_picks_the_mode_at_the_boundaries() {
        let bp = TUI_BREAKPOINTS;
        assert_eq!(mode(200.0, bp), Mode::Wide);
        assert_eq!(mode(150.0, bp), Mode::Wide);
        assert_eq!(mode(149.0, bp), Mode::Medium);
        assert_eq!(mode(90.0, bp), Mode::Medium);
        assert_eq!(mode(89.0, bp), Mode::Narrow);
        assert_eq!(mode(0.0, bp), Mode::Narrow);
    }

    #[test]
    fn visible_panes_always_include_the_focused_one() {
        for m in [Mode::Wide, Mode::Medium, Mode::Narrow] {
            for f in Pane::ALL {
                let v = visible(m, f);
                assert!(
                    v.contains(&f)
                        || (m == Mode::Medium
                            && f == Pane::Terminal
                            && v.contains(&Pane::Terminal)),
                    "{m:?} {f:?} {v:?}"
                );
                assert!(
                    v.windows(2)
                        .all(|w| Pane::ALL.iter().position(|p| *p == w[0])
                            < Pane::ALL.iter().position(|p| *p == w[1])),
                    "保持从左到右的顺序"
                );
            }
        }
        assert_eq!(
            visible(Mode::Medium, Pane::Explorer),
            [Pane::Explorer, Pane::Viewer]
        );
        assert_eq!(
            visible(Mode::Medium, Pane::Terminal),
            [Pane::Viewer, Pane::Terminal]
        );
        assert_eq!(visible(Mode::Narrow, Pane::Viewer), [Pane::Viewer]);
    }

    #[test]
    fn focus_cycles_both_ways() {
        let mut p = Pane::Explorer;
        for _ in 0..3 {
            p = p.next();
        }
        assert_eq!(p, Pane::Explorer);
        assert_eq!(Pane::Explorer.prev(), Pane::Terminal);
    }
}
