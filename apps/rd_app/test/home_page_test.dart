// 首次连接要等电脑上确认：等待期间要有说明，且重复点击不能另起连接。原生库用假 API 顶替。
import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:rd_app/app_env.dart';
import 'package:rd_app/home_page.dart';
import 'package:rd_app/src/rust/api/account.dart';
import 'package:rd_app/src/rust/api/client.dart';
import 'package:rd_app/src/rust/frb_generated.dart';

import 'fake_vault.dart';

const _keyPath = '/tmp/rd-home-test/device.key';

class _FakeApi implements RustLibApi {
  // 在用例里创建：建在 fake-async 区域之外的 Future，pump 推不动它的回调
  late Completer<RdClient> connecting;
  int connects = 0;

  @override
  Future<AccountStatus> crateApiAccountAccountStatus({required AccountParams params}) async => const AccountStatus(loggedIn: true);

  @override
  Future<List<AccountDevice>> crateApiAccountAccountDevices({required AccountParams params}) async => const [
        AccountDevice(idHex: 'aa', name: 'my-mac', isHost: true, fingerprint: 'f1', online: true, isSelf: false, added: 0),
      ];

  @override
  Future<RdClient> crateApiClientRdClientConnect({required ConnectParams params}) {
    connects++;
    return connecting.future;
  }

  @override
  dynamic noSuchMethod(Invocation invocation) => throw UnimplementedError('${invocation.memberName}');
}

void main() {
  final api = _FakeApi();
  setUpAll(() => RustLib.initMock(api: api));

  testWidgets('等电脑确认时有提示，重复点击只建一条连接；失败后恢复原状', (t) async {
    api.connecting = Completer<RdClient>();
    final env = AppEnv(
      server: 'ws://127.0.0.1:1/ws',
      pin: '',
      keyPath: _keyPath,
      deviceName: 'phone',
      release: false,
      vault: MemoryVault()..data[_keyPath] = '${'a1' * 32}\n${'b2' * 32}\n',
    );
    await t.pumpWidget(MaterialApp(home: HomePage(env: env)));
    await t.pump();

    await t.tap(find.text('my-mac'));
    await t.pump();
    expect(find.textContaining('需要在电脑上点“允许”'), findsOneWidget);
    await t.tap(find.text('my-mac'));
    await t.pump();
    expect(api.connects, 1);

    api.connecting.completeError(StateError('rejected'));
    await t.pump();
    await t.pump();
    expect(find.textContaining('需要在电脑上点“允许”'), findsNothing);
    expect(find.byType(SnackBar), findsOneWidget);
    await t.pumpWidget(const SizedBox());
  });
}
