import 'dart:io' show Platform;
import 'dart:typed_data';

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';

/// 读取手机剪贴板里的图片（Android 原生实现，转成 PNG 字节）。没有图片返回 null。
class ClipboardImage {
  static const _channel = MethodChannel('rustdev/image_paste');

  /// 测试注入；为 null 时走原生通道。
  @visibleForTesting
  static Future<Uint8List?> Function()? reader;

  static Future<Uint8List?> read() async {
    final r = reader;
    if (r != null) return r();
    if (kIsWeb || !Platform.isAndroid) return null;
    return _channel.invokeMethod<Uint8List>('getClipboardImage');
  }
}
