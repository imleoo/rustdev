// Markdown 预览：只加载当前项目内的相对图片，网络地址和越界路径只显示占位。
import 'dart:convert';
import 'dart:typed_data';

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:rd_app/markdown_page.dart';
import 'package:rd_app/remote_terminal.dart';
import 'package:rd_app/src/rust/api/client.dart';

final onePxPng = base64Decode('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=');

class FakeRemote extends RemoteTerminal {
  FakeRemote()
      : super(params: const ConnectParams(serverUrl: '', hostPublicHex: '', keyPath: ''));

  final reads = <String>[];

  @override
  Future<HostEvent_File> readFile(String project, String path) async {
    final data = utf8.encode(
      '![本地](img/a.png)\n\n![上级](../img/b.png)\n\n![远程](https://example.com/c.png)\n\n![绝对](/d.png)\n',
    );
    return HostEvent_File(
      project: project,
      path: path,
      size: BigInt.from(data.length),
      truncated: false,
      binary: false,
      data: Uint8List.fromList(data),
      rev: '1',
    );
  }

  @override
  Future<Uint8List> readBytes(
    String project,
    String path, {
    void Function(int got, int total)? onProgress,
    bool Function()? cancelled,
  }) async {
    reads.add('$project:$path');
    return onePxPng;
  }
}

void main() {
  testWidgets('Markdown 预览加载项目内相对图片，网络和越界地址只显示占位', (t) async {
    final r = FakeRemote();
    await t.pumpWidget(MaterialApp(home: MarkdownPage(remote: r, project: 'p', path: 'docs/a.md')));
    await t.pumpAndSettle();
    expect(r.reads, ['p:docs/img/a.png', 'p:img/b.png']);
    expect(find.byType(Image), findsNWidgets(2));
    expect(find.textContaining('图片：远程（不加载）'), findsOneWidget);
    expect(find.textContaining('图片：绝对（不在项目内）'), findsOneWidget);
  });
}
