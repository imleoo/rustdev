// ignore_for_file: invalid_use_of_visible_for_testing_member, unnecessary_import
// 本文件在 tool/ 下，分析器不把它当测试文件；它确实只在 flutter test 里运行，所以放行这两类提示。
// 把 App 的真实页面用演示数据渲染成 PNG，给推广站用。不是真机截图。
// 用法（在 apps/rd_app 下）：
//   flutter test tool/render_screenshots_test.dart --dart-define=SHOTS_OUT=/绝对路径/输出目录
// 字体取自 macOS 系统字体，只用于渲染，不随仓库分发。
import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';
import 'dart:ui' as ui;

import 'package:flutter/material.dart';
import 'package:flutter/rendering.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:rd_app/app_env.dart';
import 'package:rd_app/home_page.dart';
import 'package:rd_app/login_page.dart';
import 'package:rd_app/markdown_page.dart';
import 'package:rd_app/projects_page.dart';
import 'package:rd_app/remote_terminal.dart';
import 'package:rd_app/sessions_page.dart';
import 'package:rd_app/src/rust/api/account.dart';
import 'package:rd_app/src/rust/api/client.dart';
import 'package:rd_app/src/rust/frb_generated.dart';
import 'package:rd_app/terminal_page.dart';
import 'package:shared_preferences/shared_preferences.dart';

const _out = String.fromEnvironment('SHOTS_OUT');
const _iconFont = String.fromEnvironment('ICON_FONT');

Future<void> _font(String family, String path) async {
  final l = FontLoader(family)..addFont(Future.value(ByteData.sublistView(File(path).readAsBytesSync())));
  await l.load();
}

/// 演示用的远程：所有数据都在内存里，不连网络也不需要原生库。
class DemoRemote extends RemoteTerminal {
  DemoRemote() : super(params: const ConnectParams(serverUrl: '', hostPublicHex: '', keyPath: ''));

  static const readme = '''# acme-shop

演示用的电商后端：购物车、结算、优惠券。

## 模块

| 模块 | 说明 |
|---|---|
| `cart` | 增删商品、合并重复项 |
| `checkout` | 汇总价格并创建订单 |
| `coupon` | 优惠券校验与折扣 |

## 结算流程

1. 校验库存
2. 计算优惠
3. 创建订单并支付

> 改动由手机上的 AI 会话完成，回到电脑后可以继续。
''';

  static const diff = '''diff --git a/src/checkout.ts b/src/checkout.ts
--- a/src/checkout.ts
+++ b/src/checkout.ts
@@ -1,5 +1,7 @@
 import { Item, subtotal } from "./cart";
+import { discount } from "./coupon";

-export function total(cart: Item[]): number {
-  return subtotal(cart);
+export function total(cart: Item[], code?: string) {
+  const base = subtotal(cart);
+  return Math.max(0, base - discount(base, code));
 }
''';

  @override
  void refreshSessions() {}
  @override
  void refreshProjects() {}
  @override
  Future<List<DirEntry>> listDir(String project, String path) async => [
        DirEntry(name: 'src', isDir: true, size: BigInt.zero, modified: 1797000000),
        DirEntry(name: 'tests', isDir: true, size: BigInt.zero, modified: 1797000000),
        DirEntry(name: 'README.md', isDir: false, size: BigInt.from(520), modified: 1797000000),
        DirEntry(name: 'package.json', isDir: false, size: BigInt.from(92), modified: 1797000000),
      ];
  @override
  Future<String> gitStatus(String project) async => ' M src/checkout.ts\n?? src/coupon.ts\n';
  @override
  Future<HostEvent_GitDiff> gitDiff(String project, {String? path}) async =>
      HostEvent_GitDiff(project: project, path: path, text: diff, truncated: false);
  @override
  Future<HostEvent_File> readFile(String project, String path) async {
    final data = Uint8List.fromList(_utf8(readme));
    return HostEvent_File(project: project, path: path, size: BigInt.from(data.length), truncated: false, binary: false, data: data, rev: '1');
  }

  static List<int> _utf8(String s) => const Utf8Encoder().convert(s);
}

class _Api implements RustLibApi {
  @override
  Future<AccountStatus> crateApiAccountAccountStatus({required AccountParams params}) async =>
      const AccountStatus(loggedIn: true, account: AccountInfo(contact: 'a***@example.com', created: 1797000000));

  @override
  Future<List<AccountDevice>> crateApiAccountAccountDevices({required AccountParams params}) async => [
        const AccountDevice(idHex: 'aa11', name: 'MacBook Pro', isHost: true, fingerprint: '3F9A 2C71', online: true, isSelf: false, added: 1797000000),
        const AccountDevice(idHex: 'bb22', name: 'Ubuntu 工作站', isHost: true, fingerprint: '81D0 5E4B', online: true, isSelf: false, added: 1797000000),
        const AccountDevice(idHex: 'cc33', name: 'Windows 台式机', isHost: true, fingerprint: 'C4E7 90A2', online: false, isSelf: false, added: 1797000000),
        const AccountDevice(idHex: 'dd44', name: 'Pixel 8', isHost: false, fingerprint: '12B8 7F3D', online: true, isSelf: true, added: 1797000000),
      ];

  @override
  dynamic noSuchMethod(Invocation i) => throw UnimplementedError('${i.memberName}');
}

const _ansi = '\x1b[1;38;5;213m●\x1b[0m \x1b[1m修复：优惠券抵扣超过小计时出现负数\x1b[0m\r\n\r\n'
    '  \x1b[2m读取\x1b[0m src/checkout.ts\r\n'
    '  \x1b[2m分析\x1b[0m total() 未限制下限\r\n\r\n'
    '\x1b[1;38;5;42m●\x1b[0m 编辑 \x1b[4msrc/checkout.ts\x1b[0m\r\n'
    '  \x1b[31m- return base - discount\x1b[0m\r\n'
    '  \x1b[32m+ return Math.max(0, base - discount)\x1b[0m\r\n\r\n'
    '\x1b[1;38;5;42m●\x1b[0m 运行 \x1b[4mnpm test\x1b[0m\r\n'
    '  \x1b[32m✓\x1b[0m cart  相同 sku 合并数量\r\n'
    '  \x1b[32m✓\x1b[0m coupon  满减规则在门槛内生效\r\n'
    '  \x1b[32m✓\x1b[0m checkout  折扣超过小计时为 0\r\n'
    '  \x1b[2mTests  3 passed (3)\x1b[0m\r\n\r\n'
    '\x1b[1;38;5;39m●\x1b[0m 已完成，改动 2 处，全部通过。\r\n'
    '  要我提交吗？\r\n\r\n'
    '\x1b[38;5;39macme-shop\x1b[0m \x1b[90m(main)\x1b[0m \x1b[38;5;213m❯\x1b[0m ';

void main() {
  final key = GlobalKey();

  setUpAll(() async {
    expect(_out, isNotEmpty, reason: '需要 --dart-define=SHOTS_OUT=输出目录');
    Directory(_out).createSync(recursive: true);
    await _font('Roboto', '/System/Library/Fonts/SFNS.ttf');
    await _font('MaterialIcons', _iconFont);
    await _font('Hei', '/System/Library/Fonts/Hiragino Sans GB.ttc');
    await _font('Menlo', '/System/Library/Fonts/Menlo.ttc');
    await _font('monospace', '/System/Library/Fonts/Menlo.ttc');
    await _font('Noto Sans Mono CJK SC', '/System/Library/Fonts/Hiragino Sans GB.ttc');
    RustLib.initMock(api: _Api());
  });

  Widget app(Widget home) => RepaintBoundary(
        key: key,
        child: MaterialApp(
          debugShowCheckedModeBanner: false,
          theme: ThemeData(colorSchemeSeed: Colors.indigo, brightness: Brightness.dark, useMaterial3: true, fontFamilyFallback: const ['Hei']),
          home: home,
        ),
      );

  Future<void> shot(WidgetTester t, String name) async {
    await t.runAsync(() async {
      final ro = key.currentContext!.findRenderObject()! as RenderRepaintBoundary;
      final img = await ro.toImage(pixelRatio: 3);
      final bd = await img.toByteData(format: ui.ImageByteFormat.png);
      File('$_out/$name.png').writeAsBytesSync(bd!.buffer.asUint8List());
    });
  }

  void phone(WidgetTester t) {
    t.view.physicalSize = const Size(1170, 2532);
    t.view.devicePixelRatio = 3;
    addTearDown(t.view.reset);
  }

  DemoRemote remote() {
    final r = DemoRemote();
    r.state.value = LinkState.connected;
    r.tools.value = ['claude', 'codex', 'shell'];
    r.toolsLoaded.value = true;
    r.sessions.value = [
      const SessionInfo(id: 1, name: 'claude', rows: 40, cols: 48, running: true, attached: 1, cwd: '/home/me/remote-console'),
      const SessionInfo(id: 2, name: 'codex', rows: 40, cols: 48, running: true, attached: 0, cwd: '/home/me/blog'),
      const SessionInfo(id: 3, name: 'shell', rows: 40, cols: 48, running: false, exitCode: 0, attached: 0, cwd: '/home/me'),
    ];
    r.sessionsLoaded.value = true;
    r.projects.value = const [
      ProjectInfo(id: 'acme-shop', name: 'acme-shop', relPath: '~/code/acme-shop', branch: 'main', dirty: true, lastCommit: 'feat: 购物车与结算', lastCommitTime: 1797000000),
      ProjectInfo(id: 'notes-cli', name: 'notes-cli', relPath: '~/code/notes-cli', branch: 'main', dirty: true, lastCommit: 'init', lastCommitTime: 1796900000),
    ];
    return r;
  }

  testWidgets('登录页', (t) async {
    phone(t);
    SharedPreferences.setMockInitialValues({});
    await t.pumpWidget(app(LoginPage(env: AppEnv(server: 'wss://b517.com/rustdev/ws', pin: '', keyPath: '', deviceName: 'Pixel 8', release: true))));
    await t.pumpAndSettle();
    await shot(t, 'android-login');
  });

  testWidgets('我的宿主机', (t) async {
    phone(t);
    SharedPreferences.setMockInitialValues({});
    await t.pumpWidget(app(HomePage(env: AppEnv(server: 'wss://b517.com/rustdev/ws', pin: '', keyPath: '', deviceName: 'Pixel 8', release: true))));
    await t.runAsync(() => Future<void>.delayed(const Duration(milliseconds: 200)));
    await t.pump();
    await t.pump(const Duration(milliseconds: 300));
    await shot(t, 'android-hosts');
    await t.pumpWidget(const SizedBox());
  });

  testWidgets('会话列表', (t) async {
    phone(t);
    SharedPreferences.setMockInitialValues({});
    await t.pumpWidget(app(SessionsPage(remote: remote())));
    await t.pumpAndSettle();
    await shot(t, 'android-sessions');
  });

  testWidgets('终端', (t) async {
    phone(t);
    SharedPreferences.setMockInitialValues({});
    final r = remote();
    r.attachedSession.value = 1;
    await t.pumpWidget(app(TerminalPage(tool: 'claude', remote: r, title: 'claude')));
    await t.pump(const Duration(milliseconds: 400));
    r.terminal.write(_ansi);
    await t.pump(const Duration(milliseconds: 400));
    await shot(t, 'android-terminal');
    await t.pumpWidget(const SizedBox());
  });

  testWidgets('项目列表', (t) async {
    phone(t);
    SharedPreferences.setMockInitialValues({});
    await t.pumpWidget(app(ProjectsPage(remote: remote())));
    await t.pumpAndSettle();
    await shot(t, 'android-projects');
  });

  testWidgets('Git 改动', (t) async {
    phone(t);
    SharedPreferences.setMockInitialValues({});
    final r = remote();
    await t.pumpWidget(app(ProjectPage(remote: r, project: r.projects.value.first)));
    await t.pumpAndSettle();
    final tab = find.textContaining('改动');
    if (tab.evaluate().isNotEmpty) {
      await t.tap(tab.first);
      await t.pumpAndSettle();
    }
    await shot(t, 'android-changes');
  });

  testWidgets('Markdown', (t) async {
    phone(t);
    SharedPreferences.setMockInitialValues({});
    await t.pumpWidget(app(MarkdownPage(remote: remote(), project: 'acme-shop', path: 'README.md')));
    await t.pumpAndSettle();
    await shot(t, 'android-markdown');
  });
}
