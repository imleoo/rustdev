import 'package:flutter/foundation.dart' show kReleaseMode, visibleForTesting;
import 'package:path_provider/path_provider.dart';
import 'package:shared_preferences/shared_preferences.dart';

import 'src/rust/api/account.dart';
import 'src/rust/api/client.dart';

// 发布构建时用 --dart-define 写入服务地址与 server 公钥，用户不需要输入
const defServer = String.fromEnvironment('RD_SERVER');
const defPin = String.fromEnvironment('RD_PIN');

/// App 版本，与 pubspec.yaml 的 `version:` 保持一致；“检查新版本”拿它与 GitHub 上的最新 tag 比较。
const appVersion = '0.1.1';

/// 本机运行环境：服务地址、钉扎公钥、设备密钥路径与设备名。账号与终端连接共用。
class AppEnv {
  AppEnv({
    required this.server,
    required this.pin,
    required this.keyPath,
    required this.deviceName,
    /// 是否按发布版处理（只允许 wss://）。默认取当前构建；测试可以指定。
    @visibleForTesting bool? release,
  }) : _release = release ?? kReleaseMode;

  final bool _release;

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
    _requireSecure();
    final prefs = await SharedPreferences.getInstance();
    await prefs.setString('server', server.trim());
    await prefs.setString('pin', pin.trim());
    await prefs.setString('name', deviceName.trim());
  }

  bool get configured => server.trim().isNotEmpty;

  /// 服务地址是用户自己填的（不是发布构建写死的）：连不上时要给修改入口，改了也不会被构建配置盖掉。
  bool get serverEditable => defServer.isEmpty;

  /// 发布版只允许 wss://：账号与终端的控制帧要经过 server 中转，明文 ws:// 会被网络上的人读到或篡改。
  /// 调试版不限制，方便连本机或局域网的开发 server。
  String? get insecureReason => _release && !server.trim().toLowerCase().startsWith('wss://') ? '发布版只允许 wss:// 服务地址，当前地址不安全：$server' : null;

  /// 发布版遇到明文地址就抛出：账号和终端的连接参数都经过这里，登录页改了地址也绕不过去。
  void _requireSecure() {
    final bad = insecureReason;
    if (bad != null) throw bad;
  }

  AccountParams get account {
    _requireSecure();
    return _account;
  }

  AccountParams get _account => AccountParams(
        serverUrl: server.trim(),
        serverPinHex: pin.trim().isEmpty ? null : pin.trim(),
        keyPath: keyPath,
      );

  ConnectParams hostParams(String hostIdHex) {
    _requireSecure();
    return _hostParams(hostIdHex);
  }

  ConnectParams _hostParams(String hostIdHex) => ConnectParams(
        serverUrl: server.trim(),
        hostPublicHex: hostIdHex,
        serverPinHex: pin.trim().isEmpty ? null : pin.trim(),
        keyPath: keyPath,
      );
}
