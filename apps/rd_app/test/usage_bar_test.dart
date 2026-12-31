// 订阅用量：旧宿主机不发请求、不显示；新宿主机的数据整理与桌面端一致。
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:shared_preferences/shared_preferences.dart';
import 'package:rd_app/remote_terminal.dart';
import 'package:rd_app/sessions_page.dart';
import 'package:rd_app/src/rust/api/client.dart';
import 'package:rd_app/usage_bar.dart';

import 'remote_terminal_test.dart' show FakeNet, params;

const claude = ToolUsage(
  tool: 'claude',
  plan: 'pro',
  windows: [
    UsageWindow(label: '5h', usedPct: 43),
    UsageWindow(label: '7d', usedPct: 91),
    UsageWindow(label: 'old', usedPct: 10, resetsAt: 1),
  ],
  consumed: [],
  asOf: 100,
);

void main() {
  setUp(() => SharedPreferences.setMockInitialValues({}));
  test('过期窗口不显示，同名窗口留最紧的', () {
    const u = ToolUsage(
      tool: 'agy',
      windows: [
        UsageWindow(label: 'gemini 5h', usedPct: 20),
        UsageWindow(label: 'claude 5h', usedPct: 80),
        UsageWindow(label: '7d', usedPct: 5, resetsAt: 10),
      ],
      consumed: [],
      asOf: 0,
    );
    expect(usageSegments(u, now: 100).map((s) => '${s.label} ${s.value}'), [
      '5h 80%',
    ]);
  });

  test('10.5 之前的宿主机不发用量请求，10.5 起连上就问', () async {
    for (final (minor, asked) in [(4, false), (5, true)]) {
      final net = FakeNet()..minor = minor;
      final r = RemoteTerminal(params: params, connector: net.connect);
      await r.connect();
      r.refreshUsage();
      expect(
        net.current.calls.contains('listUsage'),
        asked,
        reason: '10.$minor',
      );
      r.close();
    }
  });

  testWidgets('用量卡片可以收起，收起后显示最紧的百分比，下次打开仍是收起的', (t) async {
    SharedPreferences.setMockInitialValues({});
    final net = FakeNet()..minor = 5;
    final r = RemoteTerminal(params: params, connector: net.connect);
    await r.connect();
    await t.pumpWidget(MaterialApp(home: SessionsPage(remote: r)));
    net.current.emit(const HostEvent.usage(list: [claude]));
    await t.pump();
    await t.tap(find.byTooltip('收起'));
    await t.pump();
    expect(find.text('5h · 43%'), findsNothing);
    expect(find.textContaining('claude 91%'), findsOneWidget);
    expect(find.text('模型用量详情'), findsNothing); // 收起按钮不顺带打开详情

    // 重新进页面
    await t.pumpWidget(const SizedBox());
    await t.pumpWidget(MaterialApp(home: SessionsPage(remote: r)));
    await t.pump();
    expect(find.textContaining('claude 91%'), findsOneWidget);
    await t.tap(find.byTooltip('展开'));
    await t.pump();
    expect(find.text('5h · 43%'), findsOneWidget);
    expect((await SharedPreferences.getInstance()).getBool('usage_bar_collapsed'), false);
    await t.pumpWidget(const SizedBox());
    r.close();
  });

  testWidgets('宿主机回了用量就显示在会话列表顶部，点开看详情', (t) async {
    final net = FakeNet()..minor = 5;
    final r = RemoteTerminal(params: params, connector: net.connect);
    await r.connect();
    await t.pumpWidget(MaterialApp(home: SessionsPage(remote: r)));
    expect(find.byIcon(Icons.chevron_right), findsNothing);
    net.current.emit(const HostEvent.usage(list: [claude]));
    await t.pump();
    final line = find.text('5h · 43%');
    expect(line, findsOneWidget);
    expect(find.text('7d · 91%'), findsOneWidget);
    expect(find.text('91%'), findsOneWidget);
    expect(find.textContaining('10%'), findsNothing);
    await t.tap(line);
    await t.pump();
    await t.pump(const Duration(seconds: 1)); // 会话列表还在转圈，不能 pumpAndSettle
    expect(find.text('模型用量详情'), findsOneWidget);
    expect(find.text('pro'), findsOneWidget);
    expect(find.text('已用 91%'), findsOneWidget);
    expect(find.text('窗口已重置'), findsOneWidget);

    // 面板开着时点刷新：发出请求，新数据直接换上
    net.current.calls.clear();
    await t.tap(find.byTooltip('刷新').last);
    expect(net.current.calls, contains('listUsage'));
    net.current.emit(
      const HostEvent.usage(
        list: [
          ToolUsage(
            tool: 'codebuddy',
            windows: [],
            consumed: [UsageAmount(label: '24h', credits: 27.3)],
            asOf: 0,
            error: '用量接口不可达：io: end of file',
          ),
        ],
      ),
    );
    await t.pump();
    expect(find.text('24h 已消耗'), findsOneWidget);
    expect(find.text('读取失败：用量接口不可达'), findsOneWidget);
    expect(find.text('io: end of file'), findsOneWidget);
    await t.pumpWidget(const SizedBox());
    r.close();
  });
}
