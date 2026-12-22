import 'package:flutter_secure_storage/flutter_secure_storage.dart';

/// 设备私钥的存放处。抽成接口，是为了让迁移、新装、写入失败这几条路径能在没有原生插件的测试里跑。
abstract class DeviceKeyVault {
  /// 读取设备私钥内容（两行 hex）。返回 null 表示没有存储；读取本身失败则抛出。
  Future<String?> read(String keyPath);

  /// 保存设备私钥内容。
  Future<void> write(String keyPath, String content);
}

/// Android 上的实现：`flutter_secure_storage`，密钥由 Android Keystore 保护。
class SecureStorageVault implements DeviceKeyVault {
  const SecureStorageVault();

  static const _storage = FlutterSecureStorage(aOptions: AndroidOptions());

  /// 从 [keyPath] 推导 secure storage 的 key。
  static String _storageKey(String keyPath) => 'rd_app_device_key_$keyPath';

  @override
  Future<String?> read(String keyPath) => _storage.read(key: _storageKey(keyPath));

  @override
  Future<void> write(String keyPath, String content) => _storage.write(key: _storageKey(keyPath), value: content);
}
