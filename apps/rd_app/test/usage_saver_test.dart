import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:rd_app/remote_terminal.dart';
import 'package:rd_app/src/rust/api/account.dart';
import 'package:rd_app/src/rust/api/client.dart';
import 'package:rd_app/usage_saver.dart';
import 'package:shared_preferences/shared_preferences.dart';

import 'remote_terminal_test.dart' show FakeNet, params;

const host = AccountDevice(idHex: 'aa', name: 'my-mac', isHost: true, fingerprint: 'f1', online: true, isSelf: false, added: 0);

ToolUsage tool(List<UsageWindow> windows) =>
    ToolUsage(tool: 'claude', plan: 'Max 20x', asOf: 100, windows: windows, consumed: const []);

void main() {
  setUp(() => SharedPreferences.setMockInitialValues({}));

  test('5 小时窗口已重置时，7 天的数字不顶到外环', () {
    final (outer, inner) = ringSegments(
      tool(const [UsageWindow(label: '5h', usedPct: 80, resetsAt: 10), UsageWindow(label: '7d', usedPct: 30, resetsAt: 1000)]),
      now: 100,
    );
    expect(outer, isNull);
    expect(inner!.percent, 30);
  });

  testWidgets('读到用量后画出表盘；屏保关掉时连接一起放掉', (t) async {
    t.view.physicalSize = const Size(2400, 1080);
    t.view.devicePixelRatio = 3;
    addTearDown(t.view.reset);
    final net = FakeNet()..minor = 5;
    var closed = 0;
    late RemoteTerminal remote;
    await t.pumpWidget(MaterialApp(
      home: UsageSaver(
        hosts: const [host],
        connect: (_) async {
          remote = RemoteTerminal(params: params, connector: net.connect, keepInBackground: false);
          await remote.connect();
          return remote;
        },
        onClosed: () => closed++,
      ),
    ));
    await t.pump();
    net.current.emit(HostEvent.usage(list: [tool(const [UsageWindow(label: '5h', usedPct: 43), UsageWindow(label: '7d', usedPct: 12)])]));
    await t.pump();
    await t.pump();
    expect(find.text('claude'), findsOneWidget);
    expect(find.text('Max 20x'), findsOneWidget);
    expect(find.text('5h 43%'), findsOneWidget);
    expect(find.text('7d 12%'), findsOneWidget);
    await t.pumpWidget(const SizedBox());
    await t.pump(const Duration(seconds: 1));
    expect(closed, 1);
    expect(remote.state.value, LinkState.closed);
  });

  testWidgets('多台在线宿主机：点名字切换，下次横屏还是它', (t) async {
    t.view.physicalSize = const Size(2400, 1080);
    t.view.devicePixelRatio = 3;
    addTearDown(t.view.reset);
    const pi = AccountDevice(idHex: 'bb', name: 'my-pi', isHost: true, fingerprint: 'f2', online: true, isSelf: false, added: 0);
    final asked = <String>[];
    Widget saver() => MaterialApp(
          home: UsageSaver(
            hosts: const [host, pi],
            connect: (h) {
              asked.add(h.idHex);
              return Completer<RemoteTerminal>().future;
            },
            onClosed: () {},
          ),
        );
    await t.pumpWidget(saver());
    await t.pump();
    await t.tap(find.text('my-pi'));
    await t.pump();
    expect(asked, ['aa', 'bb']);
    await t.pumpWidget(const SizedBox());
    await t.pumpWidget(saver());
    await t.pump();
    expect(asked.last, 'bb');
    await t.pumpWidget(const SizedBox());
  });
}
