// 图片页面：分块读取经过真实的 RemoteTerminal（假连接），以及 Markdown 图片地址解析。
import 'dart:convert';
import 'dart:typed_data';

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:rd_app/image_page.dart';
import 'package:rd_app/projects_page.dart';
import 'package:rd_app/remote_terminal.dart';
import 'package:rd_app/src/rust/api/client.dart';

import 'remote_terminal_test.dart' show FakeNet, params;

final onePxPng = base64Decode('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=');

void main() {
  late FakeNet net;
  late RemoteTerminal r;
  setUp(() {
    net = FakeNet();
    r = RemoteTerminal(params: params, connector: net.connect);
  });

  List<String> reads() => net.current.calls.where((c) => c.startsWith('readBytes')).toList();

  Future<void> open(WidgetTester t) async {
    await r.connect();
    await t.pumpWidget(MaterialApp(home: ImagePage(remote: r, project: 'p', path: 'img/a.png')));
    await t.pump();
  }

  Future<void> reply(WidgetTester t, int offset, List<int> data, int total) async {
    net.current.emit(
      HostEvent.bytes(
        project: 'p',
        path: 'img/a.png',
        offset: BigInt.from(offset),
        data: Uint8List.fromList(data),
        total: BigInt.from(total),
      ),
    );
    await t.pump();
    await t.pump();
  }

  Future<void> finish(WidgetTester t) async {
    r.close();
    await t.pumpWidget(const SizedBox());
    await t.pump(const Duration(seconds: 20));
  }

  test('图片扩展名与 Markdown 相对路径解析', () {
    expect(isImageName('a.PNG'), isTrue);
    expect(isImageName('a.jpeg'), isTrue);
    expect(isImageName('a.webp'), isTrue);
    expect(isImageName('a.svg'), isFalse);

    expect(resolveMarkdownImagePath('README.md', Uri.parse('img/a.png')), 'img/a.png');
    expect(resolveMarkdownImagePath('docs/a.md', Uri.parse('../img/b.png')), 'img/b.png');
    expect(resolveMarkdownImagePath('docs/a.md', Uri.parse('./c%20d.png')), 'docs/c d.png');
    expect(resolveMarkdownImagePath('docs/a.md', Uri.parse('../../x.png')), isNull);
    expect(resolveMarkdownImagePath('docs/a.md', Uri.parse('..%5Cx.png')), isNull);
    expect(resolveMarkdownImagePath('docs/a.md', Uri.parse('/x.png')), isNull);
    expect(resolveMarkdownImagePath('docs/a.md', Uri.parse('https://example.com/x.png')), isNull);
    expect(resolveMarkdownImagePath('docs/a.md', Uri.parse('data:image/png;base64,AA')), isNull);

    final remote = RemoteTerminal(params: params, connector: FakeNet().connect);
    expect(projectFilePage(remote, 'p', 'a/B.PNG'), isA<ImagePage>());
    expect(projectFilePage(remote, 'p', 'a.png', line: 3), isA<ImagePage>());
    expect(projectFilePage(remote, 'p', 'a.svg'), isA<FilePage>());
    expect(projectFilePage(remote, 'p', 'a.txt'), isA<FilePage>());
  });

  testWidgets('按偏移量逐块读取，拼完才显示图片', (t) async {
    await open(t);
    expect(reads(), ['readBytes:img/a.png:0']);
    final half = onePxPng.length ~/ 2;
    await reply(t, 0, onePxPng.sublist(0, half), onePxPng.length);
    expect(find.byType(Image), findsNothing);
    expect(reads(), ['readBytes:img/a.png:0', 'readBytes:img/a.png:$half']);
    await reply(t, half, onePxPng.sublist(half), onePxPng.length);
    expect(find.byType(Image), findsOneWidget);
    await finish(t);
  });

  testWidgets('宿主机拒绝（文件过大）：显示原因，可以重试', (t) async {
    await open(t);
    net.current.emit(const HostEvent.error(message: 'file is too large to preview remotely'));
    await t.pump();
    await t.pump();
    expect(find.textContaining('too large'), findsOneWidget);
    await t.tap(find.text('重试'));
    await t.pump();
    expect(reads().last, 'readBytes:img/a.png:0');
    await finish(t);
  });

  testWidgets('中途退出页面：不再要下一块', (t) async {
    await open(t);
    await t.pumpWidget(const SizedBox());
    await reply(t, 0, onePxPng.sublist(0, 2), onePxPng.length);
    expect(reads(), ['readBytes:img/a.png:0']);
    await finish(t);
  });
}
