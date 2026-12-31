// 会话列表顶部的订阅用量卡片与详情面板。数据来自宿主机（协议 10.5），这里只做显示。
import 'package:flutter/foundation.dart';
import 'package:flutter/material.dart';
import 'package:shared_preferences/shared_preferences.dart';

import 'src/rust/api/client.dart';
import 'theme.dart';
import 'i18n.dart';

/// 条上的一项：`5h` + `43%`。
class UsageSegment {
  const UsageSegment(this.label, this.value, this.percent, {this.resetsAt});
  final String label;
  final String value;

  /// 已用百分比；累计消耗没有上限可比，为 null
  final int? percent;
  final int? resetsAt;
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
    final segment = UsageSegment(label, '${w.usedPct}%', w.usedPct, resetsAt: w.resetsAt);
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
  if (d > 0) return tr('$d 天 $h 小时', '$d d $h h');
  if (h > 0) return tr('$h 小时 $m 分', '$h h $m min');
  return tr('${m < 1 ? 1 : m} 分', '${m < 1 ? 1 : m} min');
}

(IconData, Color) _toolIcon(String tool) => switch (tool) {
  'claude' => (Icons.emergency, const Color(0xFFE08A6A)),
  'codex' => (Icons.data_object, const Color(0xFF5B9BFF)),
  'agy' => (Icons.link, const Color(0xFF2CCFE0)),
  'codebuddy' => (Icons.smart_toy_outlined, const Color(0xFF8B83FF)),
  _ => (Icons.terminal, AppColors.muted),
};

class UsageBar extends StatefulWidget {
  const UsageBar({super.key, required this.live, this.onRefresh});
  final ValueListenable<List<ToolUsage>> live;
  final VoidCallback? onRefresh;

  @override
  State<UsageBar> createState() => _UsageBarState();
}

class _UsageBarState extends State<UsageBar> {
  static const _pref = 'usage_bar_collapsed';

  /// 进程内共享：换一台宿主机或滚出屏幕再回来时，不会先展开再收起
  static bool _collapsed = false;

  @override
  void initState() {
    super.initState();
    _load();
  }

  Future<void> _load() async {
    final saved = (await SharedPreferences.getInstance()).getBool(_pref) ?? false;
    if (mounted && saved != _collapsed) setState(() => _collapsed = saved);
  }

  Future<void> _toggle() async {
    setState(() => _collapsed = !_collapsed);
    await (await SharedPreferences.getInstance()).setBool(_pref, _collapsed);
  }

  /// 收起时的一行：每个工具最紧的那个百分比
  Widget _summary(BuildContext context, List<ToolUsage> usage) {
    final style = Theme.of(context).textTheme.bodySmall!.copyWith(color: AppColors.muted);
    final spans = <TextSpan>[];
    for (final u in usage) {
      final percents = usageSegments(u).map((s) => s.percent).whereType<int>();
      final top = percents.isEmpty ? null : percents.reduce((a, b) => a > b ? a : b);
      if (spans.isNotEmpty) spans.add(const TextSpan(text: '  ·  '));
      spans.add(TextSpan(text: '${u.tool} ${top == null ? '—' : '$top%'}', style: TextStyle(color: usageColor(top))));
    }
    return Text.rich(TextSpan(children: spans), style: style);
  }

  @override
  Widget build(BuildContext context) {
    final live = widget.live;
    final onRefresh = widget.onRefresh;
    final usage = live.value; // 外层列表随 live 重建
    if (usage.isEmpty) return const SizedBox.shrink();
    final theme = Theme.of(context);
    return Card(
      child: InkWell(
        onTap: () => showModalBottomSheet<void>(
          context: context,
          isScrollControlled: true,
          showDragHandle: true,
          useSafeArea: true,
          builder: (_) => _UsageSheet(live: live, onRefresh: onRefresh),
        ),
        child: Column(
          children: [
            Container(
              color: AppColors.cardHeader,
              padding: const EdgeInsets.fromLTRB(16, 12, 12, 12),
              child: Row(
                children: [
                  Expanded(
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: [
                        Text(
                          tr('模型资源统计', 'Model usage'),
                          style: theme.textTheme.titleMedium?.copyWith(
                            fontWeight: FontWeight.bold,
                          ),
                        ),
                        if (_collapsed)
                          _summary(context, usage)
                        else
                          Text(
                            tr('5小时 / 7天累计用量', '5-hour / 7-day usage'),
                            style: theme.textTheme.bodySmall?.copyWith(
                              color: AppColors.muted,
                            ),
                          ),
                      ],
                    ),
                  ),
                  IconButton(
                    icon: Icon(_collapsed ? Icons.expand_more : Icons.expand_less, color: AppColors.muted),
                    tooltip: _collapsed ? tr('展开', 'Expand') : tr('收起', 'Collapse'),
                    onPressed: _toggle,
                  ),
                ],
              ),
            ),
            if (!_collapsed) const Divider(height: 1),
            if (!_collapsed) Padding(
              padding: const EdgeInsets.symmetric(horizontal: 14),
              child: Column(
                children: [
                  for (final (i, u) in usage.indexed) ...[
                    if (i > 0) const Divider(height: 1),
                    _line(context, u),
                  ],
                ],
              ),
            ),
          ],
        ),
      ),
    );
  }

  /// 一个工具一行：名称列定宽、数值列等宽，多个工具之间上下对齐。
  Widget _line(BuildContext context, ToolUsage u) {
    final style = Theme.of(context).textTheme.labelMedium!;
    final segments = usageSegments(u);
    final (icon, color) = _toolIcon(u.tool);
    final columns = segments.length < 2 ? 2 : segments.length;
    return Padding(
      padding: const EdgeInsets.symmetric(vertical: 12),
      child: Row(
        children: [
          IconTile(icon, color, size: 30),
          const SizedBox(width: 8),
          SizedBox(
            width: MediaQuery.textScalerOf(context).scale(76),
            child: Row(
              children: [
                Flexible(
                  child: Text(
                    u.tool,
                    style: style.copyWith(
                      fontSize: 13,
                      fontWeight: FontWeight.bold,
                    ),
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
                    color: AppColors.warning,
                  ),
                ],
              ],
            ),
          ),
          // 不足两项时补空列，保持和其他行对齐
          for (var i = 0; i < columns; i++) ...[
            const SizedBox(width: 10),
            Expanded(
              child: i < segments.length
                  ? _Meter(segments[i], emphasize: i == columns - 1)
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

/// `5h · 7%` 加一条渐变进度条；最后一列右侧再放大显示百分比。
/// 累计消耗没有上限可比，只写数字，不画条。
class _Meter extends StatelessWidget {
  const _Meter(this.segment, {required this.emphasize});
  final UsageSegment segment;
  final bool emphasize;

  @override
  Widget build(BuildContext context) {
    final style = Theme.of(context).textTheme.labelSmall!;
    final percent = segment.percent;
    final warn = usageColor(percent);
    return Column(
      mainAxisSize: MainAxisSize.min,
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Row(
          children: [
            // 窄屏上缩小而不是截断：数字被省略号吃掉就没法看了
            Expanded(
              child: FittedBox(
                fit: BoxFit.scaleDown,
                alignment: Alignment.centerLeft,
                child: Text(
                  '${segment.label} · ${segment.value}',
                  style: style.copyWith(color: warn ?? AppColors.muted),
                ),
              ),
            ),
            if (emphasize && percent != null) ...[
              const SizedBox(width: 4),
              Text(
                segment.value,
                style: style.copyWith(
                  fontSize: 12,
                  fontWeight: FontWeight.bold,
                  color: warn,
                ),
              ),
            ],
          ],
        ),
        const SizedBox(height: 6),
        if (percent == null) const SizedBox(height: 6) else _Bar(percent),
      ],
    );
  }
}

/// 详情面板。跟着 [live] 实时更新，点刷新后不用关掉重开。
class _UsageSheet extends StatelessWidget {
  const _UsageSheet({required this.live, this.onRefresh});
  final ValueListenable<List<ToolUsage>> live;
  final VoidCallback? onRefresh;

  @override
  Widget build(BuildContext context) => SafeArea(
    child: Column(
      mainAxisSize: MainAxisSize.min,
      children: [
        Padding(
          padding: const EdgeInsets.fromLTRB(16, 0, 12, 4),
          child: Row(
            children: [
              Expanded(
                child: Text(
                  tr('模型用量详情', 'Model usage details'),
                  style: Theme.of(
                    context,
                  ).textTheme.titleLarge?.copyWith(fontWeight: FontWeight.bold),
                ),
              ),
              if (onRefresh != null)
                IconButton.filledTonal(
                  icon: const Icon(Icons.refresh),
                  tooltip: tr('刷新', 'Refresh'),
                  style: _round,
                  onPressed: onRefresh,
                ),
              IconButton.filledTonal(
                icon: const Icon(Icons.close),
                tooltip: tr('关闭', 'Close'),
                style: _round,
                onPressed: () => Navigator.pop(context),
              ),
            ],
          ),
        ),
        Flexible(
          child: ValueListenableBuilder<List<ToolUsage>>(
            valueListenable: live,
            builder: (_, usage, _) => ListView(
              shrinkWrap: true,
              padding: const EdgeInsets.fromLTRB(14, 0, 14, 12),
              children: [
                for (final u in usage)
                  _ToolCard(u, now: _now(), onRefresh: onRefresh),
              ],
            ),
          ),
        ),
      ],
    ),
  );

  static final _round = IconButton.styleFrom(
    backgroundColor: AppColors.chip,
    foregroundColor: AppColors.muted,
  );
}

/// 一个工具：名称与套餐、数据时间、各时间窗口、累计积分、读取错误。
class _ToolCard extends StatelessWidget {
  const _ToolCard(this.usage, {required this.now, this.onRefresh});
  final ToolUsage usage;
  final int now;
  final VoidCallback? onRefresh;

  static const _muted = TextStyle(fontSize: 12.5, color: AppColors.muted);

  bool _expired(UsageWindow w) => w.resetsAt != null && w.resetsAt! <= now;

  @override
  Widget build(BuildContext context) {
    final u = usage;
    final (icon, color) = _toolIcon(u.tool);
    return Card(
      color: AppColors.cardHeader,
      child: Padding(
        padding: const EdgeInsets.all(14),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            Row(
              children: [
                IconTile(icon, color, size: 30),
                const SizedBox(width: 10),
                Text(
                  u.tool,
                  style: const TextStyle(
                    fontSize: 16,
                    fontWeight: FontWeight.bold,
                  ),
                ),
                const SizedBox(width: 10),
                Expanded(
                  child: u.plan == null
                      ? const SizedBox.shrink()
                      : Align(
                          alignment: Alignment.centerLeft,
                          child: _Tag(u.plan!, color: const Color(0xFFF0B493)),
                        ),
                ),
                if (u.asOf > 0) ..._age(now - u.asOf),
              ],
            ),
            ..._windows(),
            if (u.consumed.isNotEmpty) ..._consumed(),
            if (u.error != null) _error(u.error!),
          ],
        ),
      ),
    );
  }

  /// 一小时内的数据算新（绿点），更早的标黄。
  List<Widget> _age(int seconds) => [
    Icon(
      Icons.circle,
      size: 9,
      color: seconds < 3600 ? AppColors.success : AppColors.warning,
    ),
    const SizedBox(width: 8),
    const Icon(Icons.schedule, size: 14, color: AppColors.muted),
    const SizedBox(width: 4),
    Text(seconds < 60 ? tr('刚刚', 'just now') : tr('${durationText(seconds)}前', '${durationText(seconds)} ago'), style: _muted),
  ];

  /// 没有重置时间的相邻两个窗口并排放，其余各占一行。
  List<Widget> _windows() {
    final all = usage.windows;
    final out = <Widget>[];
    for (var i = 0; i < all.length; i++) {
      final pair =
          all[i].resetsAt == null &&
          i + 1 < all.length &&
          all[i + 1].resetsAt == null;
      out.add(const SizedBox(height: 10));
      if (pair) {
        out.add(
          Row(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Expanded(child: _window(all[i])),
              const SizedBox(width: 16),
              Expanded(child: _window(all[++i])),
            ],
          ),
        );
      } else {
        out.add(_window(all[i]));
      }
    }
    return out;
  }

  Widget _window(UsageWindow w) {
    final expired = _expired(w);
    final warn = usageColor(w.usedPct);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Row(
          children: [
            _Tag(w.label),
            const SizedBox(width: 10),
            if (!expired)
              Text(
                tr('已用 ${w.usedPct}%', '${w.usedPct}% used'),
                style: TextStyle(fontSize: 13, color: warn),
              ),
            Expanded(
              child: Align(
                alignment: Alignment.centerRight,
                child: expired
                    ? _Tag(
                        tr('窗口已重置', 'Window has reset'),
                        color: AppColors.success,
                        icon: Icons.check,
                      )
                    : w.resetsAt == null
                    ? const SizedBox.shrink()
                    : FittedBox(
                        fit: BoxFit.scaleDown,
                        child: Text(
                          tr('${durationText(w.resetsAt! - now)}后重置', 'Resets in ${durationText(w.resetsAt! - now)}'),
                          style: _muted,
                        ),
                      ),
              ),
            ),
          ],
        ),
        if (!expired) ...[const SizedBox(height: 6), _Bar(w.usedPct)],
      ],
    );
  }

  List<Widget> _consumed() => [
    const SizedBox(height: 12),
    Row(
      children: [
        for (final (i, c) in usage.consumed.indexed) ...[
          if (i > 0) const SizedBox(width: 12),
          Expanded(
            child: Container(
              padding: const EdgeInsets.all(10),
              decoration: BoxDecoration(
                border: Border.all(color: AppColors.border),
                borderRadius: BorderRadius.circular(10),
              ),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Text(tr('${c.label} 已消耗', '${c.label} used'), style: _muted),
                  Text.rich(
                    TextSpan(
                      text: c.credits.toStringAsFixed(1),
                      style: const TextStyle(
                        fontSize: 18,
                        fontWeight: FontWeight.bold,
                      ),
                      children: [TextSpan(text: tr(' 积分', ' credits'), style: _muted)],
                    ),
                  ),
                ],
              ),
            ),
          ),
        ],
      ],
    ),
    const SizedBox(height: 8),
    Row(
      children: [
        Icon(Icons.info_outline, size: 14, color: AppColors.muted),
        SizedBox(width: 6),
        Flexible(child: Text(tr('以上为累计消耗积分，非剩余余额', 'Credits used so far, not the remaining balance'), style: _muted)),
      ],
    ),
  ];

  /// 宿主机给的原因形如 `xx 用量接口不可达：细节`，拆成标题和细节两行。
  Widget _error(String message) {
    final at = message.indexOf('：');
    final title = at < 0 ? message : message.substring(0, at);
    return Container(
      margin: const EdgeInsets.only(top: 12),
      padding: const EdgeInsets.fromLTRB(12, 8, 4, 8),
      decoration: BoxDecoration(
        color: AppColors.warning.withValues(alpha: 0.1),
        border: Border.all(color: AppColors.warning.withValues(alpha: 0.35)),
        borderRadius: BorderRadius.circular(10),
      ),
      child: Row(
        children: [
          const Icon(Icons.warning_amber, color: AppColors.warning),
          const SizedBox(width: 10),
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text(
                  tr('读取失败：$title', 'Could not read: $title'),
                  style: const TextStyle(
                    fontSize: 13,
                    color: AppColors.warning,
                  ),
                ),
                if (at >= 0)
                  Text(
                    message.substring(at + 1),
                    style: _muted.copyWith(fontFamily: 'monospace'),
                  ),
              ],
            ),
          ),
          if (onRefresh != null)
            IconButton(
              icon: const Icon(Icons.refresh, size: 18),
              tooltip: tr('重试', 'Retry'),
              onPressed: onRefresh,
            )
          else
            const SizedBox(width: 8),
        ],
      ),
    );
  }
}

/// 小圆角标签：窗口名、套餐名、“窗口已重置”。
class _Tag extends StatelessWidget {
  const _Tag(this.label, {this.color, this.icon});
  final String label;
  final Color? color;
  final IconData? icon;

  @override
  Widget build(BuildContext context) => Container(
    padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 3),
    decoration: BoxDecoration(
      color: color?.withValues(alpha: 0.15) ?? AppColors.chip,
      borderRadius: BorderRadius.circular(8),
    ),
    child: Row(
      mainAxisSize: MainAxisSize.min,
      children: [
        if (icon != null) ...[
          Icon(icon, size: 14, color: color),
          const SizedBox(width: 4),
        ],
        Flexible(
          child: Text(
            label,
            maxLines: 1,
            overflow: TextOverflow.ellipsis,
            style: TextStyle(fontSize: 12, color: color ?? AppColors.muted),
          ),
        ),
      ],
    ),
  );
}

/// 渐变进度条；接近上限时换成告警色。
class _Bar extends StatelessWidget {
  const _Bar(this.percent);
  final int percent;

  @override
  Widget build(BuildContext context) {
    final warn = usageColor(percent);
    return ClipRRect(
      borderRadius: BorderRadius.circular(3),
      child: Container(
        height: 6,
        color: AppColors.chip,
        alignment: Alignment.centerLeft,
        child: FractionallySizedBox(
          widthFactor: (percent / 100).clamp(0, 1).toDouble(),
          heightFactor: 1,
          child: DecoratedBox(
            decoration: BoxDecoration(
              borderRadius: BorderRadius.circular(3),
              color: warn,
              gradient: warn == null
                  ? const LinearGradient(colors: AppColors.meter)
                  : null,
            ),
          ),
        ),
      ),
    );
  }
}
