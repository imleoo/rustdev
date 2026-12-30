//! 额度的界面部分：后台定时刷新，把读数整理成状态栏分段。采集在 [`rd_host::quota`]。

pub use rd_host::quota::*;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

/// 后台刷新的额度快照。
#[derive(Clone)]
pub struct Quotas;

impl Quotas {
    /// 启动后台线程；每次刷新后调用 `notify` 让界面重绘。
    pub fn spawn(notify: Arc<dyn Fn() + Send + Sync>, cfg_dir: PathBuf) -> Self {
        let _ = std::thread::Builder::new()
            .name("quota".into())
            .spawn(move || loop {
                refresh_due(&cfg_dir);
                notify();
                std::thread::sleep(Duration::from_secs(30));
            });
        Self
    }

    pub fn snapshot(&self) -> Vec<ToolQuota> {
        snapshot()
    }
}

/// 距离某个时刻还有多久：`2 小时 15 分` / `3 天 4 小时`；已过去返回 `None`。
pub fn remaining_text(until: i64, now: i64, cjk: bool) -> Option<String> {
    let secs = until - now;
    if secs <= 0 {
        return None;
    }
    let (d, h, m) = (secs / 86400, secs % 86400 / 3600, secs % 3600 / 60);
    Some(match (d, h, cjk) {
        (0, 0, true) if m == 0 => "不到 1 分".to_string(),
        (0, 0, false) if m == 0 => "under 1 min".to_string(),
        (0, 0, true) => format!("{m} 分"),
        (0, 0, false) => format!("{m} min"),
        (0, _, true) => format!("{h} 小时 {m} 分"),
        (0, _, false) => format!("{h} h {m} min"),
        (_, _, true) => format!("{d} 天 {h} 小时"),
        (_, _, false) => format!("{d} d {h} h"),
    })
}

// ───────────── 状态栏显示 ─────────────

/// 状态栏里一个窗口的一小段：`5h 43%`。
#[derive(Clone, Debug, PartialEq)]
pub struct Segment {
    /// 窗口名：`5h`、`7d`、`24h`
    pub label: String,
    /// 已用百分比（`43%`）、codebuddy 的消耗量（`232`），读不到是 `—`
    pub value: String,
    /// 已用比例 0..1，用来画底色进度；没有上限可比时为 `None`
    pub fill: Option<f32>,
    /// 0 正常，1 偏高（≥70%），2 将尽（≥90%）
    pub level: u8,
}

pub struct Display {
    /// 工具名：`claude`
    pub name: String,
    /// 最近一次刷新失败：数据可能是旧的（界面在名字前画一个警告点）
    pub stale: bool,
    /// 每个窗口一段（5 小时、每周……），不合并
    pub segments: Vec<Segment>,
    pub tooltip: String,
}

/// 窗口名取最后一个词：`gemini 5h` → `5h`，同名的窗口合成一段，取其中最紧的。
fn segment_label(label: &str) -> &str {
    label.rsplit(' ').next().unwrap_or(label)
}

/// 把一个工具的额度整理成状态栏分段和悬停详情；还没读过也没出错时返回 `None`（不占位）。
pub fn display(q: &ToolQuota, now: i64, cjk: bool) -> Option<Display> {
    let Some(r) = &q.reading else {
        return q.error.as_ref().map(|e| Display {
            name: q.tool.to_string(),
            stale: true,
            segments: vec![Segment {
                label: String::new(),
                value: "—".into(),
                fill: None,
                level: 0,
            }],
            tooltip: format!("{}：{}", q.tool, e.pick(cjk)),
        });
    };
    let mut tip = vec![match &r.plan {
        Some(p) => format!("{}（{p}）", q.tool),
        None => q.tool.to_string(),
    }];
    let amount = |v: f64| {
        if v < 100.0 {
            format!("{v:.1}")
        } else {
            format!("{v:.0}")
        }
    };
    let mut segments: Vec<Segment> = vec![];
    for (label, v) in &r.consumed {
        segments.push(Segment {
            label: label.clone(),
            value: amount(*v),
            fill: None,
            level: 0,
        });
        tip.push(if cjk {
            format!("{label}：已消耗 {} 积分", amount(*v))
        } else {
            format!("{label}: {} credits used", amount(*v))
        });
    }
    if !r.consumed.is_empty() {
        tip.push(if cjk {
            "这是本机会话记录累计的消耗，不是剩余余额".into()
        } else {
            "Sum of credits used in local session logs, not the remaining balance".to_string()
        });
    }
    for w in &r.windows {
        let live = w.resets_at.is_none_or(|t| t > now);
        let label = segment_label(&w.label).to_string();
        if live {
            // 先取整再判等级：显示成 90% 的就按 90% 的颜色，不会出现“89.6% 显示 90% 却还是黄色”
            let shown = w.used_pct.round();
            let level = if shown >= 90.0 {
                2
            } else if shown >= 70.0 {
                1
            } else {
                0
            };
            let (value, fill) = (
                format!("{}%", shown as i64),
                Some((w.used_pct / 100.0).clamp(0.0, 1.0) as f32),
            );
            match segments.iter_mut().find(|s| s.label == label) {
                Some(s) if s.fill.is_some_and(|f| f >= fill.unwrap_or(0.0)) => {}
                Some(s) => {
                    *s = Segment {
                        label,
                        value,
                        fill,
                        level,
                    }
                }
                None => segments.push(Segment {
                    label,
                    value,
                    fill,
                    level,
                }),
            }
            let reset = w.resets_at.and_then(|t| remaining_text(t, now, cjk));
            tip.push(match (reset, cjk) {
                (Some(r), true) => format!(
                    "{}：已用 {}%，{r}后重置",
                    w.label,
                    w.used_pct.round() as i64
                ),
                (Some(r), false) => format!(
                    "{}: {}% used, resets in {r}",
                    w.label,
                    w.used_pct.round() as i64
                ),
                (None, true) => format!("{}：已用 {}%", w.label, w.used_pct.round() as i64),
                (None, false) => format!("{}: {}% used", w.label, w.used_pct.round() as i64),
            });
        } else {
            if !segments.iter().any(|s| s.label == label) {
                segments.push(Segment {
                    label,
                    value: "—".into(),
                    fill: None,
                    level: 0,
                });
            }
            tip.push(if cjk {
                format!("{}：窗口已重置，用一次 {} 后刷新", w.label, q.tool)
            } else {
                format!("{}: window reset, use {} once to refresh", w.label, q.tool)
            });
        }
    }
    let age = if now - r.as_of < 60 {
        if cjk {
            "刚刚".to_string()
        } else {
            "just now".to_string()
        }
    } else {
        remaining_text(now, r.as_of, cjk)
            .map(|t| {
                if cjk {
                    format!("{t}前")
                } else {
                    format!("{t} ago")
                }
            })
            .unwrap_or_default()
    };
    tip.push(if cjk {
        format!("数据时间：{age}")
    } else {
        format!("As of: {age}")
    });
    if let Some(e) = &q.error {
        tip.push(if cjk {
            format!("最近一次刷新失败：{}", e.zh)
        } else {
            format!("Last refresh failed: {}", e.en)
        });
    }
    if segments.is_empty() {
        segments.push(Segment {
            label: String::new(),
            value: "—".into(),
            fill: None,
            level: 0,
        });
    }
    Some(Display {
        name: q.tool.to_string(),
        stale: q.error.is_some(),
        segments,
        tooltip: tip.join("\n"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_labels_and_remaining_text() {
        assert_eq!(window_label(300), "5h");
        assert_eq!(window_label(10080), "7d");
        assert_eq!(window_label(45), "45m");
        assert_eq!(
            remaining_text(1000 + 2 * 3600 + 15 * 60, 1000, true).as_deref(),
            Some("2 小时 15 分")
        );
        assert_eq!(
            remaining_text(1000 + 3 * 86400 + 4 * 3600, 1000, true).as_deref(),
            Some("3 天 4 小时")
        );
        assert_eq!(
            remaining_text(1000 + 90, 1000, false).as_deref(),
            Some("1 min")
        );
        assert_eq!(remaining_text(1000, 1000, true), None);
    }

    #[test]
    fn display_shows_windows_levels_and_marks_reset_windows() {
        let reading = Reading {
            plan: Some("plus".into()),
            windows: vec![
                Window {
                    label: "5h".into(),
                    used_pct: 92.4,
                    resets_at: Some(1000 + 3600),
                },
                Window {
                    label: "7d".into(),
                    used_pct: 41.0,
                    resets_at: Some(900),
                },
            ],
            consumed: vec![],
            as_of: 1000 - 300,
        };
        let q = ToolQuota {
            tool: "codex",
            reading: Some(reading),
            error: Some(String::from("boom").into()),
        };
        let d = display(&q, 1000, true).unwrap();
        assert_eq!(d.name, "codex");
        assert_eq!(
            d.segments.len(),
            2,
            "5 小时和每周都要显示：{:?}",
            d.segments
        );
        assert_eq!(
            (
                d.segments[0].label.as_str(),
                d.segments[0].value.as_str(),
                d.segments[0].level
            ),
            ("5h", "92%", 2)
        );
        assert!(
            d.segments[0].fill.is_some_and(|f| (f - 0.924).abs() < 1e-3),
            "{:?}",
            d.segments[0].fill
        );
        assert_eq!(
            (
                d.segments[1].label.as_str(),
                d.segments[1].value.as_str(),
                d.segments[1].fill
            ),
            ("7d", "—", None)
        );
        assert!(
            d.tooltip.contains("5h：已用 92%，1 小时 0 分后重置"),
            "{}",
            d.tooltip
        );
        assert!(d.tooltip.contains("7d：窗口已重置"), "{}", d.tooltip);
        assert!(
            d.tooltip.contains("数据时间：5 分前") && d.tooltip.contains("最近一次刷新失败：boom"),
            "{}",
            d.tooltip
        );
        let failed = ToolQuota {
            tool: "claude",
            reading: None,
            error: Some(Text {
                zh: "令牌已过期".into(),
                en: "expired".into(),
            }),
        };
        let d = display(&failed, 1000, true).unwrap();
        assert_eq!(
            (
                d.name.as_str(),
                d.segments[0].value.as_str(),
                d.segments[0].fill
            ),
            ("claude", "—", None)
        );
        assert!(display(
            &ToolQuota {
                tool: "claude",
                reading: None,
                error: None
            },
            1000,
            true
        )
        .is_none());
    }

    #[test]
    fn display_of_consumption_is_labeled_as_used_not_remaining() {
        let q = ToolQuota {
            tool: "codebuddy",
            reading: Some(Reading {
                plan: None,
                windows: vec![],
                consumed: vec![("24h".into(), 18.72), ("7d".into(), 2124.6)],
                as_of: 100,
            }),
            error: None,
        };
        let d = display(&q, 100, true).unwrap();
        assert_eq!(
            d.segments
                .iter()
                .map(|s| (s.label.as_str(), s.value.as_str()))
                .collect::<Vec<_>>(),
            vec![("24h", "18.7"), ("7d", "2125")]
        );
        assert!(d.tooltip.contains("不是剩余余额"), "{}", d.tooltip);
    }

    #[test]
    fn display_merges_same_named_windows_keeping_the_tightest() {
        let w = |label: &str, used: f64| Window {
            label: label.into(),
            used_pct: used,
            resets_at: Some(9999),
        };
        let q = ToolQuota {
            tool: "agy",
            reading: Some(Reading {
                plan: None,
                windows: vec![
                    w("3p 5h", 0.0),
                    w("3p 7d", 43.0),
                    w("gemini 5h", 19.0),
                    w("gemini 7d", 58.0),
                ],
                consumed: vec![],
                as_of: 0,
            }),
            error: None,
        };
        let d = display(&q, 100, true).unwrap();
        assert_eq!(
            d.segments
                .iter()
                .map(|s| (s.label.as_str(), s.value.as_str()))
                .collect::<Vec<_>>(),
            vec![("5h", "19%"), ("7d", "58%")]
        );
        assert!(
            d.tooltip.contains("3p 7d：已用 43%") && d.tooltip.contains("gemini 5h：已用 19%"),
            "{}",
            d.tooltip
        );
    }

    #[test]
    fn alert_level_follows_the_rounded_number_and_tiny_ages_read_naturally() {
        let w = |used: f64| Window {
            label: "5h".into(),
            used_pct: used,
            resets_at: Some(9999),
        };
        let mk = |used: f64, as_of: i64, error: Option<&str>| ToolQuota {
            tool: "claude",
            reading: Some(Reading {
                plan: None,
                windows: vec![w(used)],
                consumed: vec![],
                as_of,
            }),
            error: error.map(|e| e.to_string().into()),
        };
        // 89.6% 显示成 90%，就按 90% 的等级（红）
        let d = display(&mk(89.6, 100, None), 100, true).unwrap();
        assert_eq!(
            (d.segments[0].value.as_str(), d.segments[0].level),
            ("90%", 2)
        );
        let d = display(&mk(69.5, 100, None), 100, true).unwrap();
        assert_eq!(
            (d.segments[0].value.as_str(), d.segments[0].level),
            ("70%", 1)
        );
        assert_eq!(
            display(&mk(69.4, 100, None), 100, true).unwrap().segments[0].level,
            0
        );
        // 刚读到：刚刚；半分钟前也是刚刚，不是“0 分前”
        assert!(display(&mk(10.0, 100, None), 100, true)
            .unwrap()
            .tooltip
            .contains("数据时间：刚刚"));
        assert!(display(&mk(10.0, 70, None), 100, true)
            .unwrap()
            .tooltip
            .contains("数据时间：刚刚"));
        assert!(display(&mk(10.0, 10, None), 100, true)
            .unwrap()
            .tooltip
            .contains("数据时间：1 分前"));
        assert_eq!(
            remaining_text(1030, 1000, true).as_deref(),
            Some("不到 1 分")
        );
        // 刷新失败：标记为过期（界面画警告点）；正常的不标
        assert!(
            display(&mk(10.0, 100, Some("令牌过期")), 100, true)
                .unwrap()
                .stale
        );
        assert!(!display(&mk(10.0, 100, None), 100, true).unwrap().stale);
    }
}
