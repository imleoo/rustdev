// 版本门控与克隆流程：用假连接驱动真实的 RemoteTerminal。
import 'dart:typed_data';

import 'package:flutter/material.dart' hide KeepAlive;
import 'package:flutter_test/flutter_test.dart';
import 'package:rd_app/clone_page.dart';
import 'package:rd_app/keep_alive.dart';
import 'package:rd_app/remote_terminal.dart';
import 'package:rd_app/src/rust/api/client.dart';

import 'remote_terminal_test.dart' show FakeClient, params;

Future<(RemoteTerminal, FakeClient)> connected({int minor = 2}) async {
  final client = FakeClient()..minor = minor;
  final remote = RemoteTerminal(params: params, connector: (_) async => client)
    ..keepAlive = KeepAlive(invoke: (_) async {}, supported: true);
  await remote.connect();
  return (remote, client);
}

void main() {
  test('an older host is never sent what it cannot understand', () async {
    final (old, oldClient) = await connected(minor: 0);
    expect(old.canPasteImage, isFalse);
    old.attach(1);
    oldClient.emit(const HostEvent.attached(session: 1, rows: 24, cols: 80));
    oldClient.emit(HostEvent.snapshot(data: Uint8List(0)));
    await Future<void>.delayed(Duration.zero);
    expect(old.inputReady, isTrue);
    expect(old.pasteImage([1]), isFalse);
    expect(oldClient.inputs, isEmpty);

    final (mid, midClient) = await connected(minor: 1);
    expect(mid.canPasteImage, isTrue);
    await expectLater(mid.uploadImage(Uint8List(1)), throwsA(contains('版本过旧')));
    await expectLater(mid.cloneRepo('a/b', '/home'), throwsA(contains('版本过旧')));
    expect(midClient.uploads, isEmpty);
    expect(midClient.clones, isEmpty);
    old.close();
    mid.close();
  });

  test('clone replies are matched by id and fail when the link drops', () async {
    final (remote, client) = await connected();
    final first = remote.cloneRepo('a/one', '/home');
    final second = remote.cloneRepo('a/two', '/home');
    final secondFails = expectLater(second, throwsA('克隆失败：x'));
    client.emit(HostEvent.cloned(id: client.clones[1].$1, error: '克隆失败：x'));
    client.emit(const HostEvent.cloned(id: 999, path: '/home/stray'));
    client.emit(HostEvent.cloned(id: client.clones[0].$1, path: '/home/one'));
    expect(await first, '/home/one');
    await secondFails;

    final pending = remote.cloneRepo('a/three', '/home');
    final lost = expectLater(pending, throwsA('连接已断开'));
    remote.close();
    await lost;
  });

  testWidgets('picking a GitHub repository clones it into the home folder', (tester) async {
    final (remote, client) = await connected();
    await tester.pumpWidget(MaterialApp(home: ClonePage(remote: remote)));
    await tester.pump();
    expect(client.calls, containsAll(['browseDir:', 'githubRepos:1']));
    client.emit(const HostEvent.browse(path: '/home/me', dirs: [], truncated: false));
    client.emit(const HostEvent.githubRepos(id: 1, repos: [GithubRepo(fullName: 'me/tool', description: '', private: true)]));
    await tester.pump();
    await tester.pump();

    await tester.tap(find.text('me/tool'));
    await tester.pump();
    await tester.tap(find.widgetWithText(FilledButton, '克隆'));
    await tester.pump();
    expect(client.clones.single.$2, 'me/tool');
    expect(client.clones.single.$3, '/home/me');
    expect(find.text('正在克隆…'), findsOneWidget);

    client.emit(HostEvent.cloned(id: client.clones.single.$1, error: '已存在同名的文件或目录：tool'));
    await tester.pump();
    await tester.pump();
    expect(find.textContaining('已存在同名'), findsOneWidget);
    remote.close();
  });
}
