import 'dart:io';

import 'package:flutter/foundation.dart' show kReleaseMode, visibleForTesting;
import 'package:path_provider/path_provider.dart';
import 'package:shared_preferences/shared_preferences.dart';

import 'secure_storage.dart';
import 'src/rust/api/account.dart';
import 'src/rust/api/client.dart';
import 'i18n.dart';

// 发布构建时用 --dart-define 写入服务地址与 server 公钥，用户不需要输入
const defServer = String.fromEnvironment('RD_SERVER');
const defPin = String.fromEnvironment('RD_PIN');

/// App 版本，与 pubspec.yaml 的 `version:` 保持一致；“检查新版本”拿它与 GitHub 上的最新 tag 比较。
const appVersion = '0.4.22';

/// 本机运行环境：服务地址、钉扎公钥、设备密钥路径与设备名。账号与终端连接共用。
class AppEnv {
  AppEnv({
    required this.server,
    required this.pin,
    required this.keyPath,
    required this.deviceName,
    /// 是否按发布版处理（只允许 wss://）。默认取当前构建；测试可以指定。
    @visibleForTesting bool? release,
    /// 设备密钥的存放处；测试换成内存实现。
    @visibleForTesting DeviceKeyVault? vault,
    /// 生成新设备密钥；测试换成固定值（原生库在单元测试里没有加载）。
    @visibleForTesting String Function()? generateKey,
  })  : _release = release ?? kReleaseMode,
        _vault = vault ?? const SecureStorageVault(),
        _generateKey = generateKey ?? generateDeviceKey;

  final bool _release;
  final DeviceKeyVault _vault;
  final String Function() _generateKey;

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
      deviceName: prefs.getString('name') ?? tr('Android 设备', 'Android device'),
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
  String? get insecureReason => _release && !server.trim().toLowerCase().startsWith('wss://') ? tr('发布版只允许 wss:// 服务地址，当前地址不安全：$server', 'Release builds only allow wss:// server addresses. This one is not secure: $server') : null;

  /// 发布版遇到明文地址就抛出：账号和终端的连接参数都经过这里，登录页改了地址也绕不过去。
  void _requireSecure() {
    final bad = insecureReason;
    if (bad != null) throw bad;
  }

  AccountParams get account {
    _requireSecure();
    _requireKey();
    return _account;
  }

  /// 设备密钥还没准备好就去连接，桥接层会退回明文文件，新装机上等于用一个临时身份登录。
  /// 宁可在这里直接报错：调用前先 `await ensureDeviceKey()`。
  void _requireKey() {
    if (_deviceKeyHex == null) throw StateError(tr('设备密钥还没准备好：先调用 ensureDeviceKey()', 'Device key not ready: call ensureDeviceKey() first'));
  }

  AccountParams get _account => AccountParams(
        serverUrl: server.trim(),
        serverPinHex: pin.trim().isEmpty ? null : pin.trim(),
        keyPath: keyPath,
        deviceKeyHex: _deviceKeyHex,
      );

  /// 当前进程内缓存的设备密钥内容（两行 hex）。在 [ensureDeviceKey] 中填充，为空表示还没准备好。
  String? _deviceKeyHex;
  Future<void>? _ensuring;

  /// 确保设备密钥可用，并尽量放进 Android Keystore 保护的安全存储。同时多处调用只会做一次。
  ///
  /// | 现状 | 做法 |
  /// |---|---|
  /// | 安全存储里已有 | 直接用，不碰明文文件 |
  /// | 只有旧版的明文 `device.key` | 先用文件内容；写进安全存储并**回读一致**后才删文件，否则保留文件 |
  /// | 都没有（新装） | 生成新密钥写进安全存储并回读；写不进去就报错，不用没存下来的身份 |
  ///
  /// 安全存储读取失败（比如 Keystore 密钥失效）直接抛出，不删任何东西、不换新身份。
  Future<void> ensureDeviceKey() {
    if (_deviceKeyHex != null) return Future.value();
    return _ensuring ??= _ensureDeviceKey().whenComplete(() => _ensuring = null);
  }

  Future<void> _ensureDeviceKey() async {
    String? stored;
    try {
      stored = await _vault.read(keyPath);
    } catch (e) {
      throw tr('读取安全存储里的设备密钥失败（没有改动任何数据）：$e', 'Could not read the device key from secure storage (nothing was changed): $e');
    }
    if (stored != null && stored.trim().isNotEmpty) {
      _deviceKeyHex = stored;
      return;
    }

    final file = File(keyPath);
    if (await file.exists()) {
      final content = await file.readAsString();
      if (content.trim().isNotEmpty) {
        _deviceKeyHex = content; // 无论迁移成败，这把密钥都能用
        if (await _store(content)) {
          try {
            await file.delete();
          } catch (_) {}
        }
        return;
      }
    }

    final generated = _generateKey();
    if (!await _store(generated)) {
      throw tr('设备密钥无法写入安全存储，已放弃：用一个没存下来的身份登录，下次启动就会变成另一台设备', 'Could not save the device key to secure storage, so sign-in was abandoned: an unsaved identity would become a different device on next launch');
    }
    _deviceKeyHex = generated;
  }

  /// 写进安全存储并回读比对；任何一步失败都返回 false。
  Future<bool> _store(String content) async {
    try {
      await _vault.write(keyPath, content);
      return await _vault.read(keyPath) == content;
    } catch (_) {
      return false;
    }
  }

  ConnectParams hostParams(String hostIdHex) {
    _requireSecure();
    _requireKey();
    return _hostParams(hostIdHex);
  }

  ConnectParams _hostParams(String hostIdHex) => ConnectParams(
        serverUrl: server.trim(),
        hostPublicHex: hostIdHex,
        serverPinHex: pin.trim().isEmpty ? null : pin.trim(),
        keyPath: keyPath,
        deviceKeyHex: _deviceKeyHex,
      );
}
