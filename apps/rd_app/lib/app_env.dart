import 'package:path_provider/path_provider.dart';
import 'package:shared_preferences/shared_preferences.dart';

import 'src/rust/api/account.dart';
import 'src/rust/api/client.dart';

// 发布构建时用 --dart-define 写入服务地址与 server 公钥，用户不需要输入
const defServer = String.fromEnvironment('RD_SERVER');
const defPin = String.fromEnvironment('RD_PIN');

/// 本机运行环境：服务地址、钉扎公钥、设备密钥路径与设备名。账号与终端连接共用。
class AppEnv {
  AppEnv({required this.server, required this.pin, required this.keyPath, required this.deviceName});

  String server;
  String pin;
  final String keyPath;
  String deviceName;

  static Future<AppEnv> load() async {
    final prefs = await SharedPreferences.getInstance();
    final dir = await getApplicationSupportDirectory();
    return AppEnv(
      // 发布构建写入了服务地址就以它为准，避免旧版本遗留的设置把用户带到过期的地址
      server: defServer.isNotEmpty ? defServer : (prefs.getString('server') ?? ''),
      pin: defServer.isNotEmpty ? defPin : (prefs.getString('pin') ?? ''),
      keyPath: '${dir.path}/device.key',
      deviceName: prefs.getString('name') ?? 'Android 设备',
    );
  }

  Future<void> save() async {
    final prefs = await SharedPreferences.getInstance();
    await prefs.setString('server', server.trim());
    await prefs.setString('pin', pin.trim());
    await prefs.setString('name', deviceName.trim());
  }

  bool get configured => server.trim().isNotEmpty;

  AccountParams get account => AccountParams(
        serverUrl: server.trim(),
        serverPinHex: pin.trim().isEmpty ? null : pin.trim(),
        keyPath: keyPath,
      );

  ConnectParams hostParams(String hostIdHex) => ConnectParams(
        serverUrl: server.trim(),
        hostPublicHex: hostIdHex,
        serverPinHex: pin.trim().isEmpty ? null : pin.trim(),
        keyPath: keyPath,
      );
}
