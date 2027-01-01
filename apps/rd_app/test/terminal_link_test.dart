import 'dart:convert';

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:rd_app/markdown_page.dart';
import 'package:rd_app/projects_page.dart';
import 'package:rd_app/remote_terminal.dart';
import 'package:rd_app/src/rust/api/client.dart';
import 'package:rd_app/terminal_link.dart';
import 'package:rd_app/terminal_page.dart';
import 'package:shared_preferences/shared_preferences.dart';
import 'package:xterm/xterm.dart';

const project = ProjectInfo(id: 'opaque', name: 'rd', relPath: 'work/rd', dirty: false);

class _Remote extends RemoteTerminal {
  _Remote()
    : super(
        params: const ConnectParams(serverUrl: '', hostPublicHex: '', keyPath: ''),
      );

  final reads = <(String, String)>[];
  var detaches = 0;

  @override
  void detach() => detaches++;

  @override
  void refreshProjects() =>
      projects.value = [project, const ProjectInfo(id: 'second', name: 'other', relPath: 'other', dirty: false)];

  @override
  Future<List<DirEntry>> listDir(String project, String path) async => [
    DirEntry(name: path.isEmpty ? 'src' : 'lib.rs', isDir: path.isEmpty, size: BigInt.zero),
  ];

  @override
  Future<HostEvent_File> readFile(String project, String path) async {
    reads.add((project, path));
    final data = utf8.encode('${'a\n' * 99}${'x' * 149}中🙂${'\nb' * 20}');
    return HostEvent_File(
      project: project,
      path: path,
      size: BigInt.from(data.length),
      truncated: false,
      binary: false,
      data: data,
      rev: '1',
    );
  }
}

void main() {
  TerminalLink? hit(String text, [int x = 0]) {
    final t = Terminal()..write(text);
    return TerminalLink.at(t.buffer, CellOffset(x, 0));
  }

  test('识别诊断信息中的行列、标点、宽字符和同一行的多个路径', () {
    const text = '错误：`src/lib.rs:42:7` (README.md#L2)';
    expect(hit(text, 1), isNull);
    expect(hit(text, 6), isNull);
    final link = hit(text, 18)!;
    expect((link.path, link.line, link.column), ('src/lib.rs', 42, 7));
    expect(hit(text, 29)!.line, 2);
    expect(hit('main.c:9: error')!.path, 'main.c');
    expect(hit('README.md.')!.path, 'README.md');
    expect(hit('README.md.', 9), isNull);
    expect(hit('src/示例.rs:7', 5)!.path, 'src/示例.rs');
    expect(hit('  ./src/app.rs', 4)!.relativeTo('rd', 'work/rd'), 'src/app.rs');
  });

  test('跨软折行定位，不跨硬换行或光标移动留下的空格', () {
    final term = Terminal()
      ..resize(10, 10)
      ..write('xx crates/demo/src/main.rs:12:9\r\nnext.rs');
    for (final cell in [const CellOffset(4, 0), const CellOffset(1, 1), const CellOffset(3, 2)]) {
      final link = TerminalLink.at(term.buffer, cell)!;
      expect((link.path, link.line, link.column), ('crates/demo/src/main.rs', 12, 9));
    }
    expect(TerminalLink.at(term.buffer, const CellOffset(0, 3))!.column, 9);
    expect(TerminalLink.at(term.buffer, const CellOffset(2, 4))!.path, 'next.rs');
    expect(hit('foo\x1b[5Cbar.rs', 9)!.path, 'bar.rs');
    expect(hit('foo\x1b[5Cbar.rs', 6), isNull);
  });

  test('只将匹配项目目录的本地路径转为相对路径', () {
    for (final token in ['/home/pi/work/rd/a.rs:2', r'C:\work\rd\a.rs:2', 'file:///home/pi/work/rd/a.rs:2']) {
      expect(hit(token)!.relativeTo('rd', 'work/rd'), 'a.rs');
    }
    expect(hit('file:///home/rd/a%20b.rs')!.relativeTo('rd', '.'), 'a b.rs');
    for (final token in ['/home/other/a.rs', '/home/rd2/a.rs', '/rd/sub/rd/a.rs']) {
      expect(hit(token)!.relativeTo('rd', '.'), isNull);
    }
    for (final token in [
      'https://example.org/x.rs',
      'file://example.org/x.rs',
      '1.2',
      'hello',
      'e.g.',
      '../out.rs',
      r'src\..\a.rs',
      'file:///rd/%2e%2e/etc/passwd',
      'a.rs:0',
      'a.rs:4:0',
    ]) {
      expect(hit(token), isNull, reason: token);
    }
  });

  Future<Offset> setup(WidgetTester tester, _Remote remote, {bool bound = true}) async {
    SharedPreferences.setMockInitialValues({});
    await tester.pumpWidget(
      MaterialApp(
        home: TerminalPage(remote: remote, title: 'shell', tool: 'shell', project: bound ? project : null),
      ),
    );
    await tester.pumpAndSettle();
    remote.terminal.write('src/lib.rs:100:150');
    await tester.pump();
    final render = tester.state<TerminalViewState>(find.byType(TerminalView)).renderTerminal;
    return render.localToGlobal(render.getOffset(const CellOffset(3, 0)) + const Offset(1, 1));
  }

  testWidgets('点终端链接，横纵滚动到目标行列；返回时不摘除终端', (tester) async {
    final remote = _Remote();
    final point = await setup(tester, remote);
    await tester.tapAt(point);
    await tester.pumpAndSettle();
    expect(remote.reads, [('opaque', 'src/lib.rs')]);
    expect(find.text('第 100 行 · 第 150 列'), findsOneWidget);
    final offsets = tester.stateList<ScrollableState>(
      find.descendant(of: find.byType(FilePage), matching: find.byType(Scrollable)),
    );
    expect(offsets, hasLength(2));
    expect(offsets.map((s) => s.position.pixels), everyElement(greaterThan(0)));
    await tester.pageBack();
    await tester.pumpAndSettle();
    expect(find.byType(TerminalView), findsOneWidget);
    expect(remote.detaches, 0);
  });

  testWidgets('未绑定会话先选项目，同一终端可继续从文件夹下钻', (tester) async {
    final remote = _Remote();
    final point = await setup(tester, remote, bound: false);
    await tester.tapAt(point);
    await tester.pumpAndSettle();
    expect(find.text('选择会话项目'), findsOneWidget);
    expect(remote.reads, isEmpty);
    await tester.tap(find.text('rd'));
    await tester.pumpAndSettle();
    expect(remote.reads, [('opaque', 'src/lib.rs')]);
    await tester.pageBack();
    await tester.pumpAndSettle();
    await tester.tap(find.byTooltip('项目文件'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('src'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('lib.rs'));
    await tester.pumpAndSettle();
    expect(remote.reads.length, 2);
    expect(remote.detaches, 0);
  });

  testWidgets('切换浏览项目后，链接在新项目内打开，不启动新会话', (tester) async {
    final remote = _Remote();
    final point = await setup(tester, remote);
    await tester.tap(find.byTooltip('终端选项'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('切换文件浏览项目'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('other'));
    await tester.pumpAndSettle();
    await tester.pageBack();
    await tester.pumpAndSettle();
    await tester.tapAt(point);
    await tester.pumpAndSettle();
    expect(remote.reads, [('second', 'src/lib.rs')]);
    expect(remote.detaches, 0);
  });

  testWidgets('从回滚历史中点击，不误读屏幕相同位置的新行', (tester) async {
    final remote = _Remote();
    await setup(tester, remote);
    remote.terminal.write('\r\n${'new.rs\r\n' * 100}');
    await tester.pumpAndSettle();
    final scroller = tester.state<ScrollableState>(
      find.descendant(of: find.byType(TerminalView), matching: find.byType(Scrollable)),
    );
    expect(scroller.position.maxScrollExtent, greaterThan(0));
    scroller.position.jumpTo(0);
    await tester.pumpAndSettle();
    await tester.tapAt(tester.getTopLeft(find.byType(TerminalView)) + const Offset(10, 3));
    await tester.pumpAndSettle();
    expect(remote.reads, [('opaque', 'src/lib.rs')]);
  });

  testWidgets('滑动和长按不会误开文件', (tester) async {
    final remote = _Remote();
    final point = await setup(tester, remote);
    await tester.dragFrom(point, const Offset(0, 90));
    await tester.pumpAndSettle();
    await tester.longPressAt(point);
    await tester.pumpAndSettle();
    expect(remote.reads, isEmpty);
    expect(find.byType(TerminalView), findsOneWidget);
  });

  test('Markdown 常规打开保留编辑器，带行号按源码定位', () {
    final remote = _Remote();
    expect(projectFilePage(remote, 'opaque', 'README.md'), isA<MarkdownPage>());
    expect(projectFilePage(remote, 'opaque', 'README.md', line: 3), isA<FilePage>());
  });
}
