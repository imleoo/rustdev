// 手机剪贴板图片读取：原生通道可注入，没有图片返回 null。
import 'dart:typed_data';

import 'package:flutter_test/flutter_test.dart';
import 'package:rd_app/clipboard_image.dart';

void main() {
  test('读取剪贴板图片可注入', () async {
    addTearDown(() => ClipboardImage.reader = null);
    ClipboardImage.reader = () async => Uint8List.fromList([1, 2, 3]);
    expect(await ClipboardImage.read(), [1, 2, 3]);
    ClipboardImage.reader = () async => null;
    expect(await ClipboardImage.read(), isNull);
  });
}
