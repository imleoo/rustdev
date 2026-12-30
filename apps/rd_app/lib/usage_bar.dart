// 会话列表顶部的订阅用量条与详情面板。数据来自宿主机（协议 10.5），这里只做显示。
import 'package:flutter/material.dart';

import 'src/rust/api/client.dart';

/// 条上的一段：`5h 43%`。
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
    return Material(
      color: theme.colorScheme.surfaceContainerHighest,
      child: InkWell(
        onTap: () => showModalBottomSheet<void>(
          context: context,
          isScrollControlled: true,
          builder: (_) => _UsageSheet(usage: usage),
        ),
        child: Padding(
          padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 8),
          child: Row(
            children: [
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [for (final u in usage) _line(theme, u)],
                ),
              ),
              const Icon(Icons.chevron_right, size: 18),
            ],
          ),
        ),
      ),
    );
  }

  Widget _line(ThemeData theme, ToolUsage u) {
    final segments = usageSegments(u);
    return Text.rich(
      TextSpan(
        children: [
          TextSpan(
            text: '${u.tool}  ',
            style: const TextStyle(fontWeight: FontWeight.bold),
          ),
          if (segments.isEmpty) const TextSpan(text: '—'),
          for (final (i, s) in segments.indexed) ...[
            if (i > 0) const TextSpan(text: ' · '),
            TextSpan(
              text: '${s.label} ${s.value}',
              style: TextStyle(color: usageColor(s.percent)),
            ),
          ],
          // 最近一次读取失败：数字可能是旧的
          if (u.error != null)
            const TextSpan(
              text: '  !',
              style: TextStyle(
                color: Colors.orangeAccent,
                fontWeight: FontWeight.bold,
              ),
            ),
        ],
      ),
      style: theme.textTheme.bodySmall,
      maxLines: 1,
      overflow: TextOverflow.ellipsis,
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
