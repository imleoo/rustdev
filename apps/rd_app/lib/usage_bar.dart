// 会话列表顶部的订阅用量条与详情面板。数据来自宿主机（协议 10.5），这里只做显示。
import 'package:flutter/material.dart';

import 'src/rust/api/client.dart';

/// 条上的一项：`5h` + `43%`。
class UsageSegment {
  const UsageSegment(this.label, this.value, this.percent);
  final String label;
  final String value;

  /// 已用百分比；累计消耗没有上限可比，为 null
  final int? percent;
}

int _now() => DateTime.now().millisecondsSinceEpoch ~/ 1000;

/// 和桌面端状态栏同样的整理：过了重置时间的窗口不显示，同名窗口只留最紧的一个。
List<UsageSegment> usageSegments(ToolUsage u, {int? now}) {
  final at = now ?? _now();
  final out = <UsageSegment>[
    for (final c in u.consumed)
      UsageSegment(
        c.label,
        c.credits.toStringAsFixed(c.credits < 100 ? 1 : 0),
        null,
      ),
  ];
  for (final w in u.windows) {
    if (w.resetsAt != null && w.resetsAt! <= at) continue;
    final label = w.label.split(' ').last;
    final segment = UsageSegment(label, '${w.usedPct}%', w.usedPct);
    final i = out.indexWhere((s) => s.label == label);
    if (i < 0) {
      out.add(segment);
    } else if ((out[i].percent ?? -1) < w.usedPct) {
      out[i] = segment;
    }
  }
  return out;
}

Color? usageColor(int? percent) => switch (percent) {
  null => null,
  >= 90 => Colors.redAccent,
  >= 70 => Colors.orangeAccent,
  _ => null,
};

/// `3 天 4 小时` / `2 小时 15 分` / `8 分`
String durationText(int seconds) {
  final d = seconds ~/ 86400,
      h = seconds % 86400 ~/ 3600,
      m = seconds % 3600 ~/ 60;
  if (d > 0) return '$d 天 $h 小时';
  if (h > 0) return '$h 小时 $m 分';
  return '${m < 1 ? 1 : m} 分';
}

class UsageBar extends StatelessWidget {
  const UsageBar({super.key, required this.usage});
  final List<ToolUsage> usage;

  @override
  Widget build(BuildContext context) {
    if (usage.isEmpty) return const SizedBox.shrink();
    final theme = Theme.of(context);
    return Padding(
      padding: const EdgeInsets.fromLTRB(12, 4, 12, 8),
      child: Material(
        color: theme.colorScheme.surfaceContainerHigh,
        borderRadius: BorderRadius.circular(12),
        clipBehavior: Clip.antiAlias,
        child: InkWell(
          onTap: () => showModalBottomSheet<void>(
            context: context,
            isScrollControlled: true,
            builder: (_) => _UsageSheet(usage: usage),
          ),
          child: Padding(
            padding: const EdgeInsets.fromLTRB(12, 6, 4, 6),
            child: Row(
              children: [
                Expanded(
                  child: Column(
                    children: [for (final u in usage) _line(context, u)],
                  ),
                ),
                Icon(
                  Icons.chevron_right,
                  size: 18,
                  color: theme.colorScheme.onSurfaceVariant,
                ),
              ],
            ),
          ),
        ),
      ),
    );
  }

  /// 一个工具一行：名称列定宽、数值列等宽，多个工具之间上下对齐。
  Widget _line(BuildContext context, ToolUsage u) {
    final theme = Theme.of(context);
    final style = theme.textTheme.labelMedium!;
    final segments = usageSegments(u);
    return Padding(
      padding: const EdgeInsets.symmetric(vertical: 4),
      child: Row(
        children: [
          SizedBox(
            width: MediaQuery.textScalerOf(context).scale(84),
            child: Row(
              children: [
                Flexible(
                  child: Text(
                    u.tool,
                    style: style.copyWith(fontWeight: FontWeight.bold),
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                  ),
                ),
                // 最近一次读取失败：数字可能是旧的
                if (u.error != null) ...[
                  const SizedBox(width: 2),
                  const Icon(
                    Icons.error_outline,
                    size: 13,
                    color: Colors.orangeAccent,
                  ),
                ],
              ],
            ),
          ),
          // 不足两项时补空列，保持和其他行对齐
          for (var i = 0; i < 2 || i < segments.length; i++) ...[
            const SizedBox(width: 12),
            Expanded(
              child: i < segments.length
                  ? _Meter(segments[i])
                  : i == 0
                  ? Text('—', style: style)
                  : const SizedBox.shrink(),
            ),
          ],
        ],
      ),
    );
  }
}

/// 窗口名靠左、数值靠右，下面一条细进度条；累计消耗没有上限，不画条。
class _Meter extends StatelessWidget {
  const _Meter(this.segment);
  final UsageSegment segment;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final style = theme.textTheme.labelSmall!;
    final percent = segment.percent;
    return Column(
      mainAxisSize: MainAxisSize.min,
      children: [
        Row(
          children: [
            Text(
              segment.label,
              style: style.copyWith(color: theme.colorScheme.onSurfaceVariant),
            ),
            const SizedBox(width: 4),
            Expanded(
              child: Text(
                segment.value,
                style: style.copyWith(color: usageColor(percent)),
                textAlign: TextAlign.end,
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
              ),
            ),
          ],
        ),
        const SizedBox(height: 3),
        if (percent == null)
          const SizedBox(height: 4)
        else
          LinearProgressIndicator(
            value: (percent / 100).clamp(0, 1).toDouble(),
            minHeight: 4,
            borderRadius: BorderRadius.circular(2),
            color: usageColor(percent),
            backgroundColor: theme.colorScheme.surfaceContainerHighest,
          ),
      ],
    );
  }
}

class _UsageSheet extends StatelessWidget {
  const _UsageSheet({required this.usage});
  final List<ToolUsage> usage;

  @override
  Widget build(BuildContext context) {
    final now = _now();
    final small = Theme.of(context).textTheme.bodySmall;
    return SafeArea(
      child: ListView(
        shrinkWrap: true,
        padding: const EdgeInsets.fromLTRB(16, 16, 16, 16),
        children: [
          for (final u in usage) ...[
            Text(
              u.plan == null ? u.tool : '${u.tool}（${u.plan}）',
              style: const TextStyle(fontWeight: FontWeight.bold),
            ),
            for (final w in u.windows)
              Padding(
                padding: const EdgeInsets.only(top: 6),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    if (w.resetsAt != null && w.resetsAt! <= now)
                      Text('${w.label}：窗口已重置', style: small)
                    else ...[
                      Text(
                        '${w.label}　已用 ${w.usedPct}%${w.resetsAt == null ? '' : '　${durationText(w.resetsAt! - now)}后重置'}',
                        style: small,
                      ),
                      const SizedBox(height: 4),
                      LinearProgressIndicator(
                        value: (w.usedPct / 100).clamp(0, 1).toDouble(),
                        color: usageColor(w.usedPct),
                      ),
                    ],
                  ],
                ),
              ),
            for (final c in u.consumed)
              Text(
                '${c.label}：已消耗 ${c.credits.toStringAsFixed(1)} 积分（不是剩余余额）',
                style: small,
              ),
            if (u.asOf > 0)
              Text(
                now - u.asOf < 60
                    ? '数据时间：刚刚'
                    : '数据时间：${durationText(now - u.asOf)}前',
                style: small,
              ),
            if (u.error != null)
              Text(
                '读取失败：${u.error}',
                style: small?.copyWith(color: Colors.orangeAccent),
              ),
            const SizedBox(height: 16),
          ],
        ],
      ),
    );
  }
}
