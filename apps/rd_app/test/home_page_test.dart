// 首次连接要等电脑上确认：等待期间要有说明，且重复点击不能另起连接。原生库用假 API 顶替。
import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:shared_preferences/shared_preferences.dart';
import 'package:rd_app/app_env.dart';
import 'package:rd_app/account_page.dart';
import 'package:rd_app/home_page.dart';
import 'package:rd_app/remote_terminal.dart';
import 'package:rd_app/sessions_page.dart';
import 'package:rd_app/usage_saver.dart';
import 'package:rd_app/src/rust/api/account.dart';
import 'package:rd_app/src/rust/api/client.dart';
import 'package:rd_app/src/rust/frb_generated.dart';

import 'fake_vault.dart';

const _keyPath = '/tmp/rd-home-test/device.key';

class _FakeApi implements RustLibApi {
  // 在用例里创建：建在 fake-async 区域之外的 Future，pump 推不动它的回调
  late Completer<RdClient> connecting;
  int connects = 0;
  final claimedCodes = <String>[];
  final deviceNames = <String>[];
  var offlineHosts = <AccountDevice>[];


  @override
  Future<AccountStatus> crateApiAccountAccountStatus({required AccountParams params}) async => const AccountStatus(loggedIn: true);

  @override
  Future<List<AccountDevice>> crateApiAccountAccountDevices({required AccountParams params}) async => [
        ...offlineHosts,
        const AccountDevice(idHex: 'aa', name: 'my-mac', isHost: true, fingerprint: 'f1', online: true, isSelf: false, added: 0),
      ];

  @override
  Future<String> crateApiAccountRelayServerKey({required AccountParams params}) async => '';

  @override
  Future<AccountDevice> crateApiAccountAccountClaimHost({required AccountParams params, required String code}) async {
    claimedCodes.add(code);
    return (await crateApiAccountAccountDevices(params: params)).single;
  }

  @override
  Future<void> crateApiAccountAccountRenameDevice({required AccountParams params, required String idHex, required String name}) async {
    deviceNames.add(name);
  }

  @override
  Future<RdClient> crateApiClientRdClientConnect({required ConnectParams params}) {
    connects++;
    return connecting.future;
  }

  @override
  dynamic noSuchMethod(Invocation invocation) => throw UnimplementedError('${invocation.memberName}');
}

class _FakeClient implements RdClient {
  bool closed = false;

  @override
  Stream<HostEvent> events() => const Stream.empty();

  @override
  int protocolMinor() => 5;

  @override
  void close() => closed = true;

  @override
  dynamic noSuchMethod(Invocation invocation) => null;
}

void main() {
  final api = _FakeApi();
  setUpAll(() => RustLib.initMock(api: api));

  AppEnv makeEnv() => AppEnv(
      server: 'ws://127.0.0.1:1/ws',
      pin: '',
      keyPath: _keyPath,
      deviceName: 'phone',
      release: false,
      vault: MemoryVault()..data[_keyPath] = '${'a1' * 32}\n${'b2' * 32}\n',
    );

  /// 测试默认窗口是横的，按手机竖屏跑
  void portrait(WidgetTester t) {
    t.view.physicalSize = const Size(1080, 2400);
    t.view.devicePixelRatio = 3;
    addTearDown(t.view.reset);
  }

  testWidgets('连接中有提示，重复点击只建一条连接；失败后恢复原状', (t) async {
    portrait(t);
    api.connecting = Completer<RdClient>();
    await t.pumpWidget(MaterialApp(home: HomePage(env: makeEnv())));
    await t.pump();

    await t.tap(find.text('my-mac'));
    await t.pump();
    expect(find.textContaining('正在连接'), findsOneWidget);
    await t.tap(find.text('my-mac'));
    await t.pump();
    expect(api.connects, 1);

    api.connecting.completeError(StateError('rejected'));
    await t.pump();
    await t.pump();
    expect(find.textContaining('正在连接'), findsNothing);
    expect(find.byType(SnackBar), findsOneWidget);
    await t.pumpWidget(const SizedBox());
  });
  testWidgets('离线宿主机收进折叠分组，展开后仍能看到', (t) async {
    portrait(t);
    api.offlineHosts = const [AccountDevice(idHex: 'bb', name: 'old-pc', isHost: true, fingerprint: 'f2', online: false, isSelf: false, added: 0)];
    addTearDown(() => api.offlineHosts = []);
    await t.pumpWidget(MaterialApp(home: HomePage(env: makeEnv())));
    await t.pumpAndSettle();
    expect(find.text('my-mac'), findsOneWidget);
    expect(find.text('old-pc'), findsNothing);
    await t.tap(find.text('离线 (1)'));
    await t.pumpAndSettle();
    expect(find.text('old-pc'), findsOneWidget);
    await t.pumpWidget(const SizedBox());
  });

  testWidgets('添加宿主机可取消或提交，关闭动画期间输入框仍可用', (t) async {
    portrait(t);
    await t.pumpWidget(MaterialApp(home: HomePage(env: makeEnv())));
    await t.pumpAndSettle();
    final submit = find.widgetWithText(FilledButton, '添加');
    await t.tap(find.text('添加宿主机'));
    await t.pumpAndSettle();
    expect(t.widget<FilledButton>(submit).onPressed, isNull);
    await t.enterText(find.byType(TextField), '12345678');
    await t.pump();
    expect(t.widget<FilledButton>(submit).onPressed, isNotNull);
    await t.tap(find.text('取消'));
    await t.pumpAndSettle();
    expect(api.claimedCodes, isEmpty);
    expect(t.takeException(), isNull);
    await t.tap(find.text('添加宿主机'));
    await t.pumpAndSettle();
    await t.enterText(find.byType(TextField), '12345678');
    await t.pump();
    await t.tap(submit);
    await t.pumpAndSettle();
    expect(api.claimedCodes, ['1234 5678']);
    expect(t.takeException(), isNull);
    await t.pumpWidget(const SizedBox());
  });

  testWidgets('重命名设备可取消或保存，关闭动画期间输入框仍可用', (t) async {
    portrait(t);
    await t.pumpWidget(MaterialApp(home: AccountPage(env: makeEnv())));
    await t.pumpAndSettle();
    Future<void> openRename() async {
      await t.tap(find.byTooltip('更多操作'));
      await t.pumpAndSettle();
      await t.tap(find.text('重命名'));
      await t.pumpAndSettle();
    }
    await openRename();
    expect(find.widgetWithText(TextField, 'my-mac'), findsOneWidget);
    await t.enterText(find.byType(TextField), 'discard this edit');
    await t.tap(find.text('取消'));
    await t.pumpAndSettle();
    expect(api.deviceNames, isEmpty);
    expect(t.takeException(), isNull);
    await openRename();
    await t.enterText(find.byType(TextField), 'new device name');
    await t.tap(find.text('保存'));
    await t.pumpAndSettle();
    expect(api.deviceNames, ['new device name']);
    expect(t.takeException(), isNull);
    await t.pumpWidget(const SizedBox());
  });

  testWidgets('账号页点指纹即复制；没检查过版本时不声称已是最新', (t) async {
    portrait(t);
    String? copied;
    t.binding.defaultBinaryMessenger.setMockMethodCallHandler(SystemChannels.platform, (call) async {
      if (call.method == 'Clipboard.setData') copied = (call.arguments as Map)['text'] as String;
      return null;
    });
    addTearDown(() => t.binding.defaultBinaryMessenger.setMockMethodCallHandler(SystemChannels.platform, null));
    await t.pumpWidget(MaterialApp(home: AccountPage(env: makeEnv())));
    await t.pumpAndSettle();
    expect(find.text('已是最新版本'), findsNothing);
    await t.tap(find.text('指纹: f1'));
    await t.pump();
    expect(copied, 'f1');
    await t.pumpWidget(const SizedBox());
  });
  testWidgets('手机横过来进用量屏保，转回竖屏回到列表', (t) async {
    SharedPreferences.setMockInitialValues({});
    t.view.physicalSize = const Size(2400, 1080);
    t.view.devicePixelRatio = 3;
    addTearDown(t.view.reset);
    final asked = <String>[];
    await t.pumpWidget(MaterialApp(
      home: HomePage(
        env: makeEnv(),
        saverConnect: (h) {
          asked.add(h.idHex);
          return Completer<RemoteTerminal>().future;
        },
      ),
    ));
    await t.pump();
    await t.pump();
    expect(find.byType(UsageSaver), findsOneWidget);
    expect(asked, ['aa']);
    portrait(t);
    await t.pump();
    await t.pump();
    expect(find.byType(UsageSaver), findsNothing);
    expect(find.text('my-mac'), findsOneWidget);
    await t.pumpWidget(const SizedBox());
  });

  testWidgets('从会话页返回：退场动画期间不显示“已断开”，动画结束后再关连接', (t) async {
    SharedPreferences.setMockInitialValues({});
    portrait(t);
    api.connecting = Completer<RdClient>();
    final client = _FakeClient();
    await t.pumpWidget(MaterialApp(home: HomePage(env: makeEnv())));
    await t.pump();
    await t.tap(find.text('my-mac'));
    await t.pump();
    api.connecting.complete(client);
    await t.pump();
    await t.pump(const Duration(seconds: 1));
    expect(find.byType(SessionsPage), findsOneWidget);

    t.state<NavigatorState>(find.byType(Navigator)).pop();
    await t.pump();
    await t.pump(const Duration(milliseconds: 100));
    expect(find.byType(SessionsPage), findsOneWidget); // 还在退场
    expect(find.text('已断开'), findsNothing);
    expect(client.closed, isFalse);

    await t.pump();
    await t.pump(const Duration(seconds: 1));
    expect(find.byType(SessionsPage), findsNothing);
    expect(client.closed, isTrue);
    await t.pumpWidget(const SizedBox());
  });
}
