// 发布版只允许 wss://：校验在哪里生效，以及遇到旧版本留下的明文地址时用户有路可走（R15-07）。
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:rd_app/app_env.dart';
import 'package:rd_app/login_page.dart';
import 'package:rd_app/main.dart';
import 'package:shared_preferences/shared_preferences.dart';

import 'fake_vault.dart';

const _keyPath = '/tmp/rd-boot-test/device.key';
final fakeKey = '${'a1' * 32}\n${'b2' * 32}\n';

AppEnv env(String server, {bool release = true, MemoryVault? vault}) => AppEnv(
    server: server,
    pin: '',
    keyPath: _keyPath,
    deviceName: 'phone',
    release: release,
    // widget 测试跑在 fake-async 里，真实文件 IO 不会完成：预置安全存储，走“已有密钥”这条不碰文件的路径。
    // 新装、迁移等文件相关的路径见 device_key_test.dart。
    vault: vault ?? (MemoryVault()..data[_keyPath] = fakeKey),
    generateKey: () => fakeKey);

void main() {
  setUp(() => SharedPreferences.setMockInitialValues({}));

  group('服务地址校验', () {
    test('发布版：wss:// 通过（大小写不敏感，带空白也行），ws:// 与其他写法一律不安全', () {
      expect(env('wss://host/ws').insecureReason, isNull);
      expect(env('  WSS://host/ws ').insecureReason, isNull);
      for (final bad in ['ws://host/ws', 'http://host', 'https://host', 'host:8080', 'ws://wss://x']) {
        expect(env(bad).insecureReason, isNotNull, reason: bad);
      }
    });

    test('调试版不限制，方便连本机或局域网的开发 server', () {
      expect(env('ws://127.0.0.1:8080/ws', release: false).insecureReason, isNull);
    });

    test('发布版：保存、账号参数、宿主机连接参数都过同一道校验，改了登录页也绕不过去', () async {
      final bad = env('ws://host/ws');
      await expectLater(bad.save(), throwsA(contains('wss://')));
      await bad.ensureDeviceKey();
      expect(() => bad.account, throwsA(contains('wss://')));
      expect(() => bad.hostParams('abcd'), throwsA(contains('wss://')));
      // 被拒绝的地址没有写进本机设置
      final prefs = await SharedPreferences.getInstance();
      expect(prefs.getString('server'), isNull);
    });

    test('发布版：改成 wss:// 之后可以保存并读出', () async {
      final e = env('ws://old/ws')..server = 'wss://new/ws';
      await e.ensureDeviceKey();
      await e.save();
      final prefs = await SharedPreferences.getInstance();
      expect(prefs.getString('server'), 'wss://new/ws');
      expect(e.insecureReason, isNull);
      expect(e.account.serverUrl, 'wss://new/ws');
    });
  });

  group('启动页遇到旧版本留下的明文地址', () {
    testWidgets('不是只给“重试”：给出修改服务地址的入口，并且点进去能看到、能改地址栏', (t) async {
      await t.pumpWidget(MaterialApp(home: BootPage(env: env('ws://old-host/ws'))));
      await t.pumpAndSettle();
      expect(find.textContaining('发布版只允许 wss://'), findsOneWidget);
      expect(find.text('重试'), findsNothing, reason: '重试没有用：地址不改永远是同一个错误');
      expect(find.text('修改服务地址'), findsOneWidget);

      await t.tap(find.text('修改服务地址'));
      await t.pumpAndSettle();
      expect(find.byType(LoginPage), findsOneWidget);
      // 地址栏已经展开、带着当前（不安全的）地址，旁边说明要改成 wss://
      expect(find.widgetWithText(TextField, 'ws://old-host/ws'), findsOneWidget);
      expect(find.textContaining('请把服务地址改成 wss://'), findsOneWidget);
    });

    testWidgets('在登录页仍然填明文地址：被明确拒绝，不会去连接，也不会写进设置', (t) async {
      await t.pumpWidget(MaterialApp(home: BootPage(env: env('ws://old-host/ws'))));
      await t.pumpAndSettle();
      await t.tap(find.text('修改服务地址'));
      await t.pumpAndSettle();
      await t.enterText(find.widgetWithText(TextField, '邮箱'), 'a@example.com');
      await t.pump();
      final before = find.textContaining('发布版只允许 wss://').evaluate().length; // 页面上本来就有一条说明
      await t.tap(find.text('获取验证码'));
      await t.pumpAndSettle();
      expect(find.textContaining('发布版只允许 wss://').evaluate().length, greaterThan(before), reason: '点按钮之后要多出一条真正的拒绝错误，而不是只剩原来的说明');
      final prefs = await SharedPreferences.getInstance();
      expect(prefs.getString('server'), isNull);
    });

    testWidgets('第一次使用（没有配置地址）：直接进登录页，不显示“不安全”', (t) async {
      await t.pumpWidget(MaterialApp(home: BootPage(env: env(''))));
      await t.pumpAndSettle();
      expect(find.byType(LoginPage), findsOneWidget);
      expect(find.textContaining('发布版只允许'), findsNothing);
    });
  });

  group('设备密钥：连接之前必须先取到，否则新装机每次调用都是另一个身份', () {
    test('没取密钥就要连接参数：直接报错，不会悄悄用临时身份', () {
      final e = env('wss://host/ws');
      expect(() => e.account, throwsA(isA<StateError>()));
      expect(() => e.hostParams('abcd'), throwsA(isA<StateError>()));
    });

    testWidgets('启动页：查账号之前先取密钥（旧代码不取，迁移过的老用户第二次启动就被登出）', (t) async {
      final vault = MemoryVault()..data[_keyPath] = fakeKey;
      final e = env('wss://host/ws', vault: vault);
      await t.pumpWidget(MaterialApp(home: BootPage(env: e)));
      await t.pumpAndSettle();
      expect(vault.reads, greaterThan(0), reason: '启动页没有先 ensureDeviceKey');
      expect(e.account.deviceKeyHex, fakeKey);
    });

    testWidgets('登录页：发验证码之前先取密钥（旧代码不取，登录用的是一次性的临时身份）', (t) async {
      final vault = MemoryVault()..data[_keyPath] = fakeKey;
      final e = env('wss://host/ws', vault: vault);
      await t.pumpWidget(MaterialApp(home: LoginPage(env: e)));
      await t.pumpAndSettle();
      await t.enterText(find.widgetWithText(TextField, '邮箱'), 'a@example.com');
      await t.pump();
      await t.tap(find.text('获取验证码'));
      await t.pumpAndSettle();
      expect(vault.reads, greaterThan(0), reason: '登录页没有先 ensureDeviceKey');
      expect(e.account.deviceKeyHex, fakeKey);
    });
  });

  group('用户填的地址连不上（R16-10）：始终有路可走，拼错的配置不会被存下来', () {
    testWidgets('启动时连不上：同时给“重试”和“修改服务地址”', (t) async {
      // 地址是 wss://（通过安全校验），但连接失败（这里原生库没有初始化，等同于连不上）
      await t.pumpWidget(MaterialApp(home: BootPage(env: env('wss://typo.example/ws'))));
      await t.pumpAndSettle();
      expect(find.text('重试'), findsOneWidget);
      expect(find.text('修改服务地址'), findsOneWidget, reason: '地址是用户自己填的，连不上就必须能改，不能只剩重试');
      await t.tap(find.text('修改服务地址'));
      await t.pumpAndSettle();
      expect(find.byType(LoginPage), findsOneWidget);
      expect(find.widgetWithText(TextField, 'wss://typo.example/ws'), findsOneWidget, reason: '地址栏已展开并带着当前地址');
    });

    testWidgets('在登录页改成另一个连不上的地址：不写进本机设置，内存里的配置也还原', (t) async {
      final e = env('wss://old.example/ws');
      await t.pumpWidget(MaterialApp(home: LoginPage(env: e, serverProblem: '连不上')));
      await t.pumpAndSettle();
      await t.enterText(find.widgetWithText(TextField, 'wss://old.example/ws'), 'wss://typo.example/ws');
      await t.enterText(find.widgetWithText(TextField, '邮箱'), 'a@example.com');
      await t.pump();
      await t.tap(find.text('获取验证码'));
      await t.pumpAndSettle();
      final prefs = await SharedPreferences.getInstance();
      expect(prefs.getString('server'), isNull, reason: '没有连成功的地址不能被存下来：重启之后只会反复连不上');
      expect(e.server, 'wss://old.example/ws', reason: '失败后内存里的配置还原成原来的');
    });

    testWidgets('明文地址仍然只给修改入口（重试没有用）', (t) async {
      await t.pumpWidget(MaterialApp(home: BootPage(env: env('ws://old/ws'))));
      await t.pumpAndSettle();
      expect(find.text('重试'), findsNothing);
      expect(find.text('修改服务地址'), findsOneWidget);
    });
  });
}
