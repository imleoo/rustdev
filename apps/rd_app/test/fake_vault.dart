import 'package:rd_app/secure_storage.dart';

/// 内存里的设备密钥存放处，可以按需让读、写失败，或让回读和写入的内容不一致。
class MemoryVault implements DeviceKeyVault {
  final Map<String, String> data = {};
  int reads = 0;
  int writes = 0;
  Object? failRead;
  Object? failWrite;

  /// 写入时悄悄存成别的内容（模拟存储损坏），回读就对不上。
  String Function(String)? corrupt;

  @override
  Future<String?> read(String keyPath) async {
    reads++;
    if (failRead != null) throw failRead!;
    return data[keyPath];
  }

  @override
  Future<void> write(String keyPath, String content) async {
    writes++;
    if (failWrite != null) throw failWrite!;
    data[keyPath] = corrupt?.call(content) ?? content;
  }
}
