// MarkdownPage 的保存、冲突、结果未知与退出保护：用可控的假远程驱动真实页面。
import 'dart:async';
import 'dart:convert';
import 'dart:typed_data';

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:rd_app/markdown_page.dart';
import 'package:rd_app/remote_terminal.dart';
import 'package:rd_app/src/rust/api/client.dart';

class FakeRemote extends RemoteTerminal {
  FakeRemote()
      : super(
          params: const ConnectParams(serverUrl: '', hostPublicHex: '', keyPath: ''),
        );

  /// 宿主机上这个文件现在的内容与版本。
  String disk = 'hello\n';
  int rev = 1;
  bool binary = false;
  bool nonUtf8 = false;
  bool truncated = false;

  /// 每次写入各自的结果：测试按需挂起（Completer）、抛错或放行。
  final writes = <({String text, String baseRev, Completer<void> gate})>[];
  Object? writeError; // 非空：写入这次直接抛它
  bool holdWrites = false;
  /// 写入“其实成功了但回执没到”：宿主机内容变了，调用方却收到超时。
  bool applyThenTimeout = false;
  int reads = 0;
  /// 非空时，读取一直等到它完成（模拟读回悬挂）。
  Completer<void>? holdReads;
  /// 读取时额外把宿主机上的内容改掉（模拟别处同时修改）。
  void externalEdit(String text) {
    disk = text;
    rev++;
  }

  @override
  Future<HostEvent_File> readFile(String project, String path) async {
    reads++;
    final hold = holdReads;
    if (hold != null && reads > 1) await hold.future; // 第一次是打开文件，之后的读回才悬挂
    final data = Uint8List.fromList(nonUtf8 ? <int>[0x68, 0xff, 0xfe, 0x69] : utf8.encode(disk));
    return HostEvent_File(
      project: project,
      path: path,
      size: BigInt.from(data.length),
      truncated: truncated,
      binary: binary,
      data: data,
      rev: '$rev',
    );
  }

  @override
  Future<HostEvent_Written> writeFile(String project, String path, List<int> data, String baseRev, {bool Function()? cancelled}) async {
    // 和真实实现一致：请求真正发出之前，调用方已经放弃就不发（见 RemoteTerminal._ask）
    if (cancelled?.call() ?? false) throw const CancelledRequest();
    final gate = Completer<void>();
    final text = utf8.decode(data);
    writes.add((text: text, baseRev: baseRev, gate: gate));
    if (holdWrites) await gate.future;
    if (writeError != null) {
      if (applyThenTimeout) {
        disk = text;
        rev++;
      }
      throw writeError!;
    }
    if (baseRev != '$rev') throw 'conflict: the file changed on the host since it was opened';
    disk = text;
    rev++;
    return HostEvent_Written(project: project, path: path, size: BigInt.from(data.length), rev: '$rev');
  }
}

void main() {
  late FakeRemote remote;
  setUp(() => remote = FakeRemote());

  /// 从一个首页进入 Markdown 页，这样“返回”有意义。
  Future<void> open(WidgetTester t) async {
    await t.pumpWidget(MaterialApp(
      home: Builder(
        builder: (ctx) => Scaffold(
          body: TextButton(
            onPressed: () => Navigator.of(ctx).push(MaterialPageRoute<void>(builder: (_) => MarkdownPage(remote: remote, project: 'p', path: 'a.md'))),
            child: const Text('进入'),
          ),
        ),
      ),
    ));
    await t.tap(find.text('进入'));
    await t.pumpAndSettle();
  }

  /// 切到源码页签。[spinning]：页面上有一直转的进度圈（保存中），不能用 pumpAndSettle。
  Future<void> goToSource(WidgetTester t, {bool spinning = false}) async {
    final tab = find.text('源码');
    if (tab.evaluate().isNotEmpty) {
      await t.tap(tab);
      if (spinning) {
        await t.pump(const Duration(seconds: 1));
      } else {
        await t.pumpAndSettle();
      }
    }
  }

  Future<void> edit(WidgetTester t, String text, {bool spinning = false}) async {
    await goToSource(t, spinning: spinning);
    await t.enterText(find.byType(TextField), text);
    await t.pump();
  }

  Future<void> tapSave(WidgetTester t) async {
    await t.tap(find.text('保存'));
    await t.pump();
  }

  bool onHomePage(WidgetTester t) => find.text('进入').hitTestable().evaluate().isNotEmpty;

  /// 点返回。[spinning] 为真表示页面上有一直转的进度圈（保存中），不能用 pumpAndSettle。
  Future<void> back(WidgetTester t, {bool spinning = false}) async {
    await t.pageBack();
    if (spinning) {
      await t.pump();
      await t.pump(const Duration(seconds: 1));
    } else {
      await t.pumpAndSettle();
    }
  }

  testWidgets('没有改动时直接返回，不弹确认', (t) async {
    await open(t);
    await back(t);
    expect(onHomePage(t), isTrue);
    expect(find.text('有未保存的修改'), findsNothing);
  });

  testWidgets('改了内容再返回：弹确认，继续编辑留在页面，放弃才离开', (t) async {
    await open(t);
    await edit(t, 'changed');
    await back(t);
    expect(find.text('有未保存的修改'), findsOneWidget);
    await t.tap(find.text('继续编辑'));
    await t.pumpAndSettle();
    expect(onHomePage(t), isFalse);
    await back(t);
    await t.tap(find.text('放弃修改'));
    await t.pumpAndSettle();
    expect(onHomePage(t), isTrue);
    expect(remote.writes, isEmpty, reason: '放弃就是什么都不写');
  });

  testWidgets('保存成功后恢复干净：可以直接返回，写入带的是打开时的版本号', (t) async {
    await open(t);
    await edit(t, 'saved text');
    await tapSave(t);
    await t.pumpAndSettle();
    expect(remote.writes.single.text, 'saved text');
    expect(remote.writes.single.baseRev, '1');
    expect(remote.disk, 'saved text');
    await back(t);
    expect(onHomePage(t), isTrue, reason: '保存之后是干净的');
  });

  testWidgets('保存还在途中把文字改回原文：不能当作干净而直接退出（R11-02）', (t) async {
    remote.holdWrites = true;
    await open(t);
    await edit(t, 'A');
    await tapSave(t); // 写入挂起：回执未到
    await edit(t, 'hello\n', spinning: true); // 又改回打开时的原文
    await back(t, spinning: true);
    expect(onHomePage(t), isFalse, reason: '写入还没完成，迟到的写入会把 A 写到宿主机，不能当干净退出');
    expect(find.text('有未保存的修改'), findsOneWidget);
    await t.tap(find.text('继续编辑'));
    await t.pump(const Duration(seconds: 1));
    // 回执到达后恢复正常
    remote.writes.single.gate.complete();
    await t.pumpAndSettle();
    expect(remote.disk, 'A');
  });

  testWidgets('保存期间保存按钮不可点，不会并发发出第二次写入', (t) async {
    remote.holdWrites = true;
    await open(t);
    await edit(t, 'A');
    await tapSave(t);
    final btn = t.widget<FilledButton>(find.ancestor(of: find.text('保存'), matching: find.byWidgetPredicate((w) => w is FilledButton)));
    expect(btn.onPressed, isNull);
    remote.writes.single.gate.complete();
    await t.pumpAndSettle();
    expect(remote.writes.length, 1);
  });

  testWidgets('宿主机上的文件被改过：弹冲突对话框；载入新版本放弃本地修改', (t) async {
    await open(t);
    await edit(t, 'mine');
    remote.externalEdit('theirs\n');
    await tapSave(t);
    await t.pumpAndSettle();
    expect(find.text('宿主机上的文件已被改动'), findsOneWidget);
    await t.tap(find.text('载入新版本'));
    await t.pumpAndSettle();
    expect(remote.disk, 'theirs\n', reason: '没有写入，宿主机上的内容保持');
    await back(t);
    expect(onHomePage(t), isTrue, reason: '载入新版本后是干净的');
  });

  testWidgets('冲突后选覆盖保存：先读到宿主机当前版本号，再带着它写入', (t) async {
    await open(t);
    await edit(t, 'mine');
    remote.externalEdit('theirs\n'); // rev 变成 2
    await tapSave(t);
    await t.pumpAndSettle();
    await t.tap(find.text('覆盖保存'));
    await t.pumpAndSettle();
    expect(remote.writes.length, 2);
    expect(remote.writes.last.baseRev, '2', reason: '覆盖要基于宿主机当前的版本，不是打开时的');
    expect(remote.disk, 'mine');
  });

  testWidgets('冲突后选取消：内容仍是未保存状态，退出要确认', (t) async {
    await open(t);
    await edit(t, 'mine');
    remote.externalEdit('theirs\n');
    await tapSave(t);
    await t.pumpAndSettle();
    await t.tap(find.text('取消'));
    await t.pumpAndSettle();
    await back(t);
    expect(find.text('有未保存的修改'), findsOneWidget);
  });

  testWidgets('写入超时、结果未知：即使把文字改回原文也仍算未保存（不会误判干净）', (t) async {
    await open(t);
    await edit(t, 'A');
    remote.writeError = '宿主机没有应答';
    await tapSave(t);
    await t.pumpAndSettle();
    await edit(t, 'hello\n');
    await back(t);
    expect(find.text('有未保存的修改'), findsOneWidget, reason: 'A 可能已经写进宿主机了');
    await t.tap(find.text('继续编辑'));
    await t.pumpAndSettle();
  });

  testWidgets('结果未知后重试：宿主机上其实已经是要保存的内容，就直接判定已保存，不重复写', (t) async {
    await open(t);
    await edit(t, 'A');
    remote.writeError = '宿主机没有应答';
    remote.applyThenTimeout = true; // 其实写进去了，只是回执丢了
    await tapSave(t);
    await t.pumpAndSettle();
    expect(remote.disk, 'A');
    remote.writeError = null;
    final writesBefore = remote.writes.length;
    await tapSave(t);
    await t.pumpAndSettle();
    expect(remote.writes.length, writesBefore, reason: '读回发现已经一致，不再写第二次');
    await back(t);
    expect(onHomePage(t), isTrue);
  });

  testWidgets('结果未知后重试：宿主机上是别人改的内容（既不是原文也不是我的）→ 冲突，不静默覆盖', (t) async {
    await open(t);
    await edit(t, 'A');
    remote.writeError = '宿主机没有应答';
    await tapSave(t); // 超时，实际没写进去
    await t.pumpAndSettle();
    remote.externalEdit('someone else\n');
    remote.writeError = null;
    await tapSave(t);
    await t.pumpAndSettle();
    expect(find.text('宿主机上的文件已被改动'), findsOneWidget);
    expect(remote.disk, 'someone else\n', reason: '没有静默覆盖');
  });

  testWidgets('结果未知后重试，读回悬挂期间用户放弃退出：读回完成后不能再发起写入（R15-06）', (t) async {
    await open(t);
    await edit(t, 'A');
    remote.writeError = '宿主机没有应答';
    await tapSave(t); // 超时：结果未知
    await t.pumpAndSettle();
    final writesBefore = remote.writes.length;
    remote.writeError = null;
    await edit(t, 'B'); // 现在想保存的是 B
    remote.holdReads = Completer<void>();
    await tapSave(t); // 先读回宿主机上的内容：悬挂
    await back(t, spinning: true); // 保存中退出要确认
    expect(find.text('有未保存的修改'), findsOneWidget);
    await t.tap(find.text('放弃修改'));
    // 只推进一帧：对话框刚关、页面还在退出动画里（仍然 mounted）——读回就在这个窗口里完成
    await t.pump(const Duration(milliseconds: 20));
    await t.pump(const Duration(milliseconds: 20));
    expect(find.byType(MarkdownPage, skipOffstage: false), findsOneWidget, reason: '测试前提：退出动画中页面还没销毁');
    remote.holdReads!.complete(); // 读回现在才完成
    await t.pumpAndSettle();
    expect(remote.writes.length, writesBefore, reason: '用户放弃之后，B 不能被写到宿主机');
    expect(remote.disk, isNot('B'));
  });

  testWidgets('覆盖保存的读版本号悬挂期间用户放弃退出：同样不能写入', (t) async {
    await open(t);
    await edit(t, 'mine');
    remote.externalEdit('theirs\n');
    await tapSave(t);
    await t.pumpAndSettle();
    final writesBefore = remote.writes.length;
    remote.holdReads = Completer<void>();
    await t.tap(find.text('覆盖保存')); // 先取宿主机当前版本号：悬挂
    await t.pump(const Duration(milliseconds: 100));
    await back(t, spinning: true);
    await t.tap(find.text('放弃修改'));
    await t.pump(const Duration(milliseconds: 20));
    await t.pump(const Duration(milliseconds: 20));
    expect(find.byType(MarkdownPage, skipOffstage: false), findsOneWidget, reason: '测试前提：退出动画中页面还没销毁');
    remote.holdReads!.complete();
    await t.pumpAndSettle();
    expect(remote.writes.length, writesBefore, reason: '放弃之后覆盖保存不能再写');
    expect(remote.disk, 'theirs\n');
  });

  testWidgets('不是 UTF-8 的文件：只能查看，没有保存按钮，提示原因', (t) async {
    remote.nonUtf8 = true;
    await open(t);
    expect(find.textContaining('不是 UTF-8'), findsOneWidget);
    expect(find.text('保存'), findsNothing);
    await back(t);
    expect(onHomePage(t), isTrue);
  });

  testWidgets('被截断的大文件：只能查看，不能保存', (t) async {
    remote.truncated = true;
    await open(t);
    expect(find.textContaining('只能查看'), findsOneWidget);
    expect(find.text('保存'), findsNothing);
  });

  testWidgets('二进制文件：显示原因而不是乱码', (t) async {
    remote.binary = true;
    await open(t);
    expect(find.textContaining('不是文本文件'), findsOneWidget);
  });
}
