// PDF 页面：分块读取经过真实的 RemoteTerminal（假连接），渲染部件换掉。
import 'dart:typed_data';

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:rd_app/pdf_page.dart';
import 'package:rd_app/projects_page.dart';
import 'package:rd_app/remote_terminal.dart';
import 'package:rd_app/src/rust/api/client.dart';

import 'remote_terminal_test.dart' show FakeNet, params;

void main() {
  late FakeNet net;
  late RemoteTerminal r;
  Uint8List? shown;

  setUp(() {
    net = FakeNet();
    r = RemoteTerminal(params: params, connector: net.connect);
    shown = null;
  });

  Future<void> open(WidgetTester t) async {
    await r.connect();
    await t.pumpWidget(
      MaterialApp(
        home: PdfPage(
          remote: r,
          project: 'p',
          path: 'docs/a.pdf',
          viewer: (data, name) {
            shown = data;
            return Text('viewer:$name');
          },
        ),
      ),
    );
    await t.pump();
  }

  Future<void> reply(
    WidgetTester t,
    int offset,
    List<int> data,
    int total,
  ) async {
    net.current.emit(
      HostEvent.bytes(
        project: 'p',
        path: 'docs/a.pdf',
        offset: BigInt.from(offset),
        data: Uint8List.fromList(data),
        total: BigInt.from(total),
      ),
    );
    await t.pump();
    await t.pump();
  }

  List<String> reads() =>
      net.current.calls.where((c) => c.startsWith('readBytes')).toList();

  Future<void> finish(WidgetTester t) async {
    r.close();
    await t.pumpWidget(const SizedBox());
    await t.pump(const Duration(seconds: 20));
  }

  test('.pdf 走 PDF 页面，带行号的链接也一样', () {
    final remote = RemoteTerminal(params: params, connector: FakeNet().connect);
    expect(projectFilePage(remote, 'p', 'a/B.PDF'), isA<PdfPage>());
    expect(projectFilePage(remote, 'p', 'a.pdf', line: 3), isA<PdfPage>());
    expect(projectFilePage(remote, 'p', 'a.txt'), isA<FilePage>());
  });

  testWidgets('按偏移量逐块读取，拼完才渲染', (t) async {
    await open(t);
    expect(reads(), ['readBytes:docs/a.pdf:0']);
    await reply(t, 0, [1, 2, 3], 5);
    expect(shown, isNull);
    expect(reads(), ['readBytes:docs/a.pdf:0', 'readBytes:docs/a.pdf:3']);
    await reply(t, 3, [4, 5], 5);
    expect(shown, [1, 2, 3, 4, 5]);
    expect(find.text('viewer:a.pdf'), findsOneWidget);
    await finish(t);
  });

  testWidgets('读到一半文件大小变了：报错而不是拼出坏文件，可以重试', (t) async {
    await open(t);
    await reply(t, 0, [1, 2, 3], 5);
    await reply(t, 3, [4], 4);
    expect(shown, isNull);
    expect(find.textContaining('被改动'), findsOneWidget);
    await t.tap(find.text('重试'));
    await t.pump();
    expect(reads().last, 'readBytes:docs/a.pdf:0');
    await finish(t);
  });

  testWidgets('宿主机拒绝（文件过大）：显示原因', (t) async {
    await open(t);
    net.current.emit(
      const HostEvent.error(message: 'file is too large to preview remotely'),
    );
    await t.pump();
    await t.pump();
    expect(find.textContaining('too large'), findsOneWidget);
    await finish(t);
  });

  testWidgets('中途退出页面：不再要下一块', (t) async {
    await open(t);
    await t.pumpWidget(const SizedBox());
    await reply(t, 0, [1, 2, 3], 5);
    expect(reads(), ['readBytes:docs/a.pdf:0']);
    await finish(t);
  });
}
