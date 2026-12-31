// 横屏屏保：每个模型订阅一个双环表盘（外环 5 小时、内环 7 天）。
import 'dart:async';
import 'dart:math';

import 'package:flutter/material.dart';
import 'package:shared_preferences/shared_preferences.dart';

import 'i18n.dart';
import 'remote_terminal.dart';
import 'screen.dart';
import 'src/rust/api/account.dart';
import 'src/rust/api/client.dart';
import 'theme.dart';
import 'usage_bar.dart';

/// 一个表盘要画的两圈。窗口已过重置时间或宿主机没给时为 null。
(UsageSegment?, UsageSegment?) ringSegments(ToolUsage u, {int? now}) {
  final all = usageSegments(u, now: now).where((s) => s.percent != null).toList();
  UsageSegment? find(String label) => all.where((s) => s.label == label).firstOrNull;
  // 按名字归位：5 小时窗口刚重置时，7 天的数字不能顶到外环上冒充它
  if (u.windows.any((w) => w.label.endsWith('5h') || w.label.endsWith('7d'))) {
    return (find('5h'), find('7d'));
  }
  return (all.firstOrNull, all.length > 1 ? all[1] : null);
}

/// 横屏时盖在“我的宿主机”上的屏保。自己连一台在线宿主机读用量，离开就断开。
class UsageSaver extends StatefulWidget {
  const UsageSaver({super.key, required this.hosts, required this.connect, required this.onClosed});

  /// 在线宿主机
  final List<AccountDevice> hosts;
  final Future<RemoteTerminal> Function(AccountDevice host) connect;

  /// 连接已经放掉，账号请求可以继续了
  final VoidCallback onClosed;

  @override
  State<UsageSaver> createState() => _UsageSaverState();
}

class _UsageSaverState extends State<UsageSaver> with WidgetsBindingObserver {
  static const _refreshEvery = Duration(seconds: 60);
  static const _prefHost = 'usage_saver_host';
  RemoteTerminal? _remote;
  String? _error;
  /// 用户选的宿主机；它不在线时显示第一台在线的，选择仍然保留
  String? _selected;
  int _attempt = 0;
  int _ticks = 0;
  Timer? _timer;

  AccountDevice? get _current => widget.hosts.where((h) => h.idHex == _selected).firstOrNull ?? widget.hosts.firstOrNull;

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
    unawaited(setScreensaverMode(true));
    _restore();
  }

  Future<void> _restore() async {
    final prefs = await SharedPreferences.getInstance();
    if (!mounted) return;
    _selected = prefs.getString(_prefHost);
    _start();
  }

  @override
  void dispose() {
    WidgetsBinding.instance.removeObserver(this);
    unawaited(setScreensaverMode(false));
    _stop();
    widget.onClosed();
    super.dispose();
  }

  /// 退到后台就断开：没人看的屏保不该占着连接耗电。
  @override
  void didChangeAppLifecycleState(AppLifecycleState state) {
    if (state == AppLifecycleState.resumed) {
      if (_timer == null) _start();
    } else if (state == AppLifecycleState.paused) {
      _stop();
    }
  }

  void _start() {
    _timer = Timer.periodic(_refreshEvery, (_) {
      _ticks++;
      final remote = _remote;
      if (remote == null) {
        _connect();
      } else {
        remote.refreshUsage();
      }
      if (mounted) setState(() {}); // 倒计时、时钟和防烧屏位移
    });
    _connect();
  }

  void _stop() {
    _timer?.cancel();
    _timer = null;
    _attempt++; // 在途的连接作废
    _drop();
  }

  void _drop() {
    final remote = _remote;
    _remote = null;
    remote?.usage.removeListener(_changed);
    remote?.close();
  }

  void _changed() {
    if (mounted) setState(() {});
  }

  Future<void> _connect() async {
    final host = _current;
    if (host == null) return;
    final attempt = ++_attempt;
    try {
      final remote = await widget.connect(host);
      if (attempt != _attempt || !mounted) {
        remote.close();
        return;
      }
      _remote = remote;
      remote.usage.addListener(_changed);
      setState(() => _error = null);
    } catch (e) {
      if (attempt == _attempt && mounted) setState(() => _error = shortError(e));
    }
  }

  void _select(AccountDevice host) {
    if (host.idHex == _current?.idHex) return;
    _attempt++;
    _drop();
    setState(() {
      _selected = host.idHex;
      _error = null;
    });
    unawaited(SharedPreferences.getInstance().then((p) => p.setString(_prefHost, host.idHex)));
    _connect();
  }

  String? _message(List<ToolUsage> usage) {
    if (_current == null) return tr('没有在线的宿主机', 'No host is online');
    if (_error != null) return _error;
    final remote = _remote;
    if (remote == null) return tr('正在连接…', 'Connecting…');
    if (!remote.canShowUsage) return tr('宿主机版本过旧，请先升级宿主机', 'The host is too old; upgrade it first');
    if (usage.isEmpty) return tr('正在读取用量…', 'Reading usage…');
    return null;
  }

  @override
  Widget build(BuildContext context) {
    final usage = _remote?.usage.value ?? const <ToolUsage>[];
    final now = DateTime.now();
    final message = _message(usage);
    // 静态画面每分钟挪几个像素，避免 OLED 烧屏
    final shift = Offset((_ticks % 5 - 2) * 3.0, (_ticks ~/ 5 % 3 - 1) * 3.0);
    return Material(
      color: Colors.black,
      child: GestureDetector(
        behavior: HitTestBehavior.opaque,
        onTap: () => _remote?.refreshUsage(),
        child: SafeArea(
          child: Transform.translate(
            offset: shift,
            child: Padding(
              padding: const EdgeInsets.symmetric(horizontal: 20, vertical: 12),
              child: Column(children: [
                Row(children: [
                  Text(
                    '${now.hour.toString().padLeft(2, '0')}:${now.minute.toString().padLeft(2, '0')}',
                    style: const TextStyle(fontSize: 20, color: Colors.white70),
                  ),
                  const SizedBox(width: 16),
                  Expanded(
                    child: Align(
                      alignment: Alignment.centerRight,
                      child: widget.hosts.length < 2
                          ? Text(_current?.name ?? '', style: const TextStyle(fontSize: 13, color: AppColors.muted))
                          : SingleChildScrollView(
                              scrollDirection: Axis.horizontal,
                              reverse: true,
                              child: Row(children: [
                                for (final h in widget.hosts)
                                  Padding(
                                    padding: const EdgeInsets.only(left: 8),
                                    child: ChoiceChip(
                                      label: Text(h.name),
                                      selected: h.idHex == _current?.idHex,
                                      showCheckmark: false,
                                      backgroundColor: Colors.black,
                                      selectedColor: AppColors.chip,
                                      labelStyle: TextStyle(fontSize: 13, color: h.idHex == _current?.idHex ? Colors.white : AppColors.muted),
                                      onSelected: (_) => _select(h),
                                    ),
                                  ),
                              ]),
                            ),
                    ),
                  ),
                ]),
                Expanded(
                  child: message != null
                      ? Center(child: Text(message, textAlign: TextAlign.center, style: const TextStyle(color: AppColors.muted)))
                      : Row(children: [
                          for (final u in usage)
                            Expanded(child: _Dial(u, now: now.millisecondsSinceEpoch ~/ 1000)),
                        ]),
                ),
                Text(tr('外环 5 小时 · 内环 7 天', 'Outer: 5 hours · inner: 7 days'), style: const TextStyle(fontSize: 11, color: AppColors.muted)),
              ]),
            ),
          ),
        ),
      ),
    );
  }
}

class _Dial extends StatelessWidget {
  const _Dial(this.usage, {required this.now});
  final ToolUsage usage;
  final int now;

  static const _outer = Color(0xFF7B74FF);
  static const _inner = Color(0xFF2CCFE0);

  @override
  Widget build(BuildContext context) {
    final (outer, inner) = ringSegments(usage, now: now);
    final outerColor = usageColor(outer?.percent) ?? _outer;
    final innerColor = usageColor(inner?.percent) ?? _inner;
    Widget value(UsageSegment? s, String label, Color color, double size) => Text(
          '$label ${s?.value ?? '—'}',
          style: TextStyle(fontSize: size, fontWeight: FontWeight.bold, color: color, height: 1.25),
        );
    final resets = [
      for (final s in [outer, inner])
        if (s?.resetsAt != null) tr('${s!.label} ${durationText(s.resetsAt! - now)}后重置', '${s.label} resets in ${durationText(s.resetsAt! - now)}'),
    ];
    return Padding(
      padding: const EdgeInsets.symmetric(horizontal: 6),
      child: Column(mainAxisAlignment: MainAxisAlignment.center, children: [
        Flexible(
          child: AspectRatio(
            aspectRatio: 1,
            child: LayoutBuilder(builder: (_, box) {
              final side = box.maxWidth;
              return CustomPaint(
                painter: _Rings(outer?.percent, inner?.percent, outerColor, innerColor),
                child: Center(
                  // 文字收在内环里面
                  child: SizedBox.square(
                    dimension: side * 0.52,
                    child: FittedBox(
                      fit: BoxFit.scaleDown,
                      child: Column(mainAxisSize: MainAxisSize.min, children: [
                        Text(usage.tool, style: const TextStyle(fontSize: 22, fontWeight: FontWeight.bold, color: Colors.white)),
                        if (usage.plan != null) Text(usage.plan!, style: const TextStyle(fontSize: 13, color: Color(0xFFF0B493))),
                        const SizedBox(height: 4),
                        if (outer == null && inner == null && usage.consumed.isNotEmpty)
                          for (final c in usage.consumed)
                            Text('${c.label} ${c.credits.toStringAsFixed(1)}', style: const TextStyle(fontSize: 16, color: Colors.white70))
                        else ...[
                          value(outer, '5h', outerColor, 20),
                          value(inner, '7d', innerColor, 16),
                        ],
                      ]),
                    ),
                  ),
                ),
              );
            }),
          ),
        ),
        const SizedBox(height: 8),
        for (final line in [...resets, if (usage.error != null) tr('读取失败，数字可能是旧的', 'Read failed; numbers may be stale')])
          FittedBox(
            fit: BoxFit.scaleDown,
            child: Text(line, style: const TextStyle(fontSize: 11, color: AppColors.muted)),
          ),
      ]),
    );
  }
}

/// 从 12 点方向顺时针画两圈已用量。
class _Rings extends CustomPainter {
  const _Rings(this.outer, this.inner, this.outerColor, this.innerColor);
  final int? outer;
  final int? inner;
  final Color outerColor;
  final Color innerColor;

  @override
  void paint(Canvas canvas, Size size) {
    final stroke = size.width * 0.075;
    final radius = (size.width - stroke) / 2;
    final center = size.center(Offset.zero);
    void ring(double r, int? percent, Color color) {
      final paint = Paint()
        ..style = PaintingStyle.stroke
        ..strokeWidth = stroke
        ..strokeCap = StrokeCap.round;
      canvas.drawCircle(center, r, paint..color = color.withValues(alpha: 0.16));
      if (percent == null || percent <= 0) return;
      canvas.drawArc(Rect.fromCircle(center: center, radius: r), -pi / 2, 2 * pi * (percent / 100).clamp(0, 1), false, paint..color = color);
    }

    ring(radius, outer, outerColor);
    ring(radius - stroke * 1.35, inner, innerColor);
  }

  @override
  bool shouldRepaint(_Rings old) => old.outer != outer || old.inner != inner || old.outerColor != outerColor || old.innerColor != innerColor;
}
