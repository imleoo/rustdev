// 会话列表要能看出每个会话属于哪个项目。
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:rd_app/remote_terminal.dart';
import 'package:rd_app/sessions_page.dart';
import 'package:rd_app/src/rust/api/client.dart';
import 'package:shared_preferences/shared_preferences.dart';

import 'remote_terminal_test.dart' show FakeNet, params;

SessionInfo session(int id, String cwd) => SessionInfo(id: id, name: 'claude', rows: 24, cols: 80, running: true, attached: 0, cwd: cwd);

void main() {
  test('项目名取启动目录最后一段，兼容 Windows 分隔符与根目录', () {
    expect(projectName('/home/me/remote-console'), 'remote-console');
    expect(projectName('/home/me/blog/'), 'blog');
    expect(projectName(r'C:\work\demo'), 'demo');
    expect(projectName('/'), '/');
  });

  testWidgets('每个会话显示所属项目与目录；目录未知时不显示空行', (t) async {
    final r = RemoteTerminal(params: params, connector: FakeNet().connect);
    r.sessions.value = [session(1, '/home/me/remote-console'), session(2, '/srv/blog'), session(3, '')];
    r.sessionsLoaded.value = true;
    await t.pumpWidget(MaterialApp(home: SessionsPage(remote: r)));
    expect(find.text('remote-console'), findsOneWidget);
    expect(find.text('/home/me/remote-console'), findsOneWidget);
    expect(find.text('blog'), findsOneWidget);
    expect(find.text(''), findsNothing);
    expect(t.takeException(), isNull);
  });

  testWidgets('等用户确认的会话在列表里单独标出，提醒清掉后消失', (t) async {
    final r = RemoteTerminal(params: params, connector: FakeNet().connect);
    r.sessions.value = [session(1, '/home/me/a'), session(2, '/home/me/b')];
    r.sessionsLoaded.value = true;
    r.waitingSessions.value = {2};
    await t.pumpWidget(MaterialApp(home: SessionsPage(remote: r)));
    expect(find.text('需要确认'), findsOneWidget);
    final tile2 = find.ancestor(of: find.text('claude #2'), matching: find.byType(Card));
    expect(find.descendant(of: tile2, matching: find.text('需要确认')), findsOneWidget);

    r.waitingSessions.value = {};
    await t.pump();
    expect(find.text('需要确认'), findsNothing);
  });

  testWidgets('停在列表页时定时刷新，电脑上结束的会话会自己消失；离开后停止', (t) async {
    final net = FakeNet();
    final r = RemoteTerminal(params: params, connector: net.connect);
    await r.connect();
    await t.pumpWidget(MaterialApp(home: SessionsPage(remote: r)));
    int lists() => net.current.calls.where((c) => c == 'listSessions').length;
    final before = lists();
    await t.pump(const Duration(seconds: 5));
    expect(lists(), before + 1);
    await t.pumpWidget(const SizedBox());
    await t.pump(const Duration(seconds: 10));
    expect(lists(), before + 1);
    r.close();
  });

  testWidgets('AI 会话在列表和终端页标题栏显示对应 logo，shell 不显示', (t) async {
    SharedPreferences.setMockInitialValues({});
    final r = RemoteTerminal(params: params, connector: FakeNet().connect);
    r.sessions.value = [
      for (final (i, name) in ['claude', 'codex', 'agy', 'codebuddy', 'shell'].indexed)
        SessionInfo(id: i + 1, name: name, rows: 24, cols: 80, running: true, attached: 0, cwd: '/p/$name'),
    ];
    r.sessionsLoaded.value = true;
    await t.binding.setSurfaceSize(const Size(400, 2000));
    addTearDown(() => t.binding.setSurfaceSize(null));
    await t.pumpWidget(MaterialApp(home: SessionsPage(remote: r)));
    Finder logo(String tool) => find.byWidgetPredicate(
      (w) => w is Image && w.image is AssetImage && (w.image as AssetImage).assetName == 'assets/cli/$tool.png',
    );
    for (final tool in ['claude', 'codex', 'agy', 'codebuddy']) {
      expect(logo(tool), findsOneWidget, reason: tool);
      await rootBundle.load('assets/cli/$tool.png'); // 已登记进安装包
    }
    expect(logo('shell'), findsNothing);

    await t.tap(find.text('codex #2'));
    await t.pumpAndSettle();
    expect(find.descendant(of: find.byType(AppBar), matching: logo('codex')), findsOneWidget);
  });

  Future<FakeNet> openNewSession(WidgetTester t, RemoteTerminal Function(FakeNet) make, List<ProjectInfo> projects) async {
    SharedPreferences.setMockInitialValues({});
    final net = FakeNet();
    final r = make(net);
    await r.connect();
    r.tools.value = ['claude'];
    r.toolsLoaded.value = true;
    r.sessionsLoaded.value = true;
    await t.pumpWidget(MaterialApp(home: SessionsPage(remote: r)));
    await t.tap(find.text('新建会话'));
    await t.pump();
    net.current.emit(HostEvent.projects(list: projects));
    await t.pumpAndSettle();
    return net;
  }

  const temp = ProjectInfo(id: 'p1', name: 'temp', relPath: 'temp', dirty: false);

  testWidgets('新建会话先选项目，会话建在所选项目里', (t) async {
    late RemoteTerminal r;
    final net = await openNewSession(t, (n) => r = RemoteTerminal(params: params, connector: n.connect), [temp]);
    await t.tap(find.text('temp'));
    await t.pumpAndSettle();
    expect(find.text('在 temp 里启动'), findsOneWidget);
    await t.tap(find.text('claude'));
    await t.pump();
    await t.pump(const Duration(seconds: 1));
    expect(net.current.calls, contains('newIn:p1:claude'));
    expect(net.current.calls, isNot(contains('new:claude')));
    expect(find.text('claude · temp'), findsOneWidget);
    r.close();
    await t.pumpWidget(const SizedBox());
  });

  testWidgets('没有项目时仍能不指定项目新建会话', (t) async {
    late RemoteTerminal r;
    final net = await openNewSession(t, (n) => r = RemoteTerminal(params: params, connector: n.connect), const []);
    await t.tap(find.text('不指定项目'));
    await t.pumpAndSettle();
    await t.tap(find.text('claude'));
    await t.pump();
    await t.pump(const Duration(seconds: 1));
    expect(net.current.calls, contains('new:claude'));
    r.close();
    await t.pumpWidget(const SizedBox());
  });

  testWidgets('在选项目页返回就不新建会话', (t) async {
    late RemoteTerminal r;
    final net = await openNewSession(t, (n) => r = RemoteTerminal(params: params, connector: n.connect), [temp]);
    await t.pageBack();
    await t.pumpAndSettle();
    expect(find.text('claude'), findsNothing);
    expect(net.current.calls.where((c) => c.startsWith('new')), isEmpty);
    r.close();
    await t.pumpWidget(const SizedBox());
  });
}
