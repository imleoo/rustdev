import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:rd_app/remote_terminal.dart';
import 'package:rd_app/src/rust/api/client.dart';
import 'package:xterm/xterm.dart';

/// 手指上下划动时，发给全屏程序（如 Claude Code）的滚轮序列。
Future<List<String>> _swipe(WidgetTester tester, String modes, double dy) async {
  final remote = RemoteTerminal(params: const ConnectParams(serverUrl: '', hostPublicHex: '', keyPath: ''));
  final sent = <String>[];
  remote.terminal.onOutput = sent.add;
  await tester.pumpWidget(MaterialApp(home: Scaffold(body: TerminalView(remote.terminal))));
  remote.terminal.write(modes);
  await tester.pump();
  await tester.drag(find.byType(TerminalView), Offset(0, dy));
  await tester.pumpAndSettle();
  return sent;
}

void main() {
  const fullScreen = '\x1b[?1049h\x1b[?1000h\x1b[?1002h\x1b[?1003h';

  testWidgets('SGR 滚轮按钮号是 64/65，不带 Shift 修饰位', (tester) async {
    final up = await _swipe(tester, '$fullScreen\x1b[?1006h', 200);
    expect(up, isNotEmpty);
    expect(up, everyElement(matches(RegExp(r'^\x1b\[<64;\d+;\d+M$'))));
  });

  testWidgets('向上划发 65', (tester) async {
    final down = await _swipe(tester, '$fullScreen\x1b[?1006h', -200);
    expect(down, isNotEmpty);
    expect(down, everyElement(matches(RegExp(r'^\x1b\[<65;\d+;\d+M$'))));
  });

  testWidgets('传统编码同样是 64', (tester) async {
    final up = await _swipe(tester, fullScreen, 200);
    expect(up, isNotEmpty);
    expect(up.map((s) => s.codeUnitAt(3) - 32), everyElement(64));
  });
}
