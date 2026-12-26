import 'dart:io' show Platform;

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';

/// 从手机剪贴板或相册取图片（Android 原生实现，转成 PNG 字节）。没有图片返回 null。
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

  /// 测试注入；为 null 时走原生通道。
  @visibleForTesting
  static Future<Uint8List?> Function()? picker;

  /// 打开系统相册选一张图（同样转成不超过 3 MB 的 PNG）。用户取消返回 null。
  static Future<Uint8List?> pick() async {
    final p = picker;
    if (p != null) return p();
    if (kIsWeb || !Platform.isAndroid) return null;
    return _channel.invokeMethod<Uint8List>('pickImage');
  }
}
