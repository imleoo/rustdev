import 'package:flutter/foundation.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:integration_test/integration_test.dart';
import 'package:path_provider/path_provider.dart';
import 'package:rd_app/remote_terminal.dart';
import 'package:rd_app/src/rust/api/client.dart';
import 'package:rd_app/src/rust/frb_generated.dart';

// 运行方式：flutter test integration_test/remote_terminal_test.dart -d <设备> \
//   --dart-define=RD_SERVER=ws://127.0.0.1:18443/ws --dart-define=RD_HOST=<宿主机公钥> --dart-define=RD_PIN=<server 公钥>
//
// 前提：宿主机只放行与它同一个账号的设备，所以本测试用的设备密钥（device-test.key，运行时会打印公钥）
// 必须先登记到宿主机所在的账号，否则会被 server 拒绝（not allowed）。目前没有自动化的办法做到这一点，
// 这个测试需要人工准备，不在自动化测试之内。
const server = String.fromEnvironment('RD_SERVER');
const hostPub = String.fromEnvironment('RD_HOST');
const pin = String.fromEnvironment('RD_PIN');

Future<void> waitFor(bool Function() cond, String what, {int secs = 20}) async {
  final end = DateTime.now().add(Duration(seconds: secs));
  while (!cond()) {
    if (DateTime.now().isAfter(end)) fail('超时等待：$what');
    await Future<void>.delayed(const Duration(milliseconds: 100));
  }
}

void main() {
  IntegrationTestWidgetsFlutterBinding.ensureInitialized();
  setUpAll(() async => await RustLib.init());

  testWidgets('平板上：执行命令、断开、重新挂接，屏幕状态还原', (tester) async {
    expect(server.isNotEmpty && hostPub.isNotEmpty, true, reason: '需要 --dart-define 传入 RD_SERVER 与 RD_HOST');
    await tester.runAsync(() async {
      final dir = await getApplicationSupportDirectory();
      final params = ConnectParams(
        serverUrl: server,
        hostPublicHex: hostPub,
        serverPinHex: pin.isEmpty ? null : pin,
        keyPath: '${dir.path}/device-test.key',
      );
      debugPrint('本机公钥: ${loadIdentityFromKey(keyPath: params.keyPath).$1}');

      // 第一次连接：新建会话，执行命令
      final a = RemoteTerminal(params: params);
      await a.connect();
      await waitFor(() => a.tools.value.contains('sh'), '工具列表包含 sh');
      a.newSession('sh');
      await waitFor(() => a.attachedSession.value != null && a.inputReady, '会话已挂接且快照到位');
      final session = a.attachedSession.value!;
      a.sendText('echo hi-\$((6*7))\n');
      await waitFor(() => a.terminal.buffer.getText().contains('hi-42'), '终端出现 hi-42');
      a.close();

      // 第二次连接：会话仍在宿主机上，重新挂接后整屏还原
      final b = RemoteTerminal(params: params);
      await b.connect();
      await waitFor(() => b.sessions.value.any((s) => s.id == session && s.running), '会话列表里有原会话');
      b.attach(session);
      await waitFor(() => b.terminal.buffer.getText().contains('hi-42'), '重新挂接后快照还原了 hi-42');
      b.sendText('echo again-\$((1+1))\n');
      await waitFor(() => b.terminal.buffer.getText().contains('again-2'), '重连后继续输入');
      debugPrint('终端内容:\n${b.terminal.buffer.getText()}');
      b.close();
    });
  });
}
