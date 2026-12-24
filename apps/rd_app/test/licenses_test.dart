import 'dart:io';

import 'package:flutter/foundation.dart' show LicenseRegistry;
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:rd_app/licenses.dart';

const _line =
    '--------------------------------------------------------------------------------';

void main() {
  test('按分隔线切段：第一行是 crate 列表，其余是全文', () {
    final got = parseRustLicenses(
      'serde 1.0.230, serde_json 1.0.157\n\nMIT text line1\nline2\n$_line\nrand 0.9.0\n\nApache text\n$_line\n',
    );
    expect(got.length, 2);
    expect(got[0].packages, ['serde 1.0.230', 'serde_json 1.0.157']);
    expect(got[0].text, 'MIT text line1\nline2');
    expect(got[1].packages, ['rand 0.9.0']);
  });

  test('缺全文或缺 crate 名的残段被丢弃，不会产生空条目', () {
    expect(parseRustLicenses('only-head\n$_line\n\n\n$_line\n'), isEmpty);
  });

  test('仓库里生成的真实资源能解析，且包含核心依赖', () {
    final raw = File('assets/licenses/rust-third-party.txt').readAsStringSync();
    final got = parseRustLicenses(raw);
    expect(got.length, greaterThan(20));
    final all = got.expand((l) => l.packages).join(' ');
    expect(all, contains('serde '));
    expect(all, contains('snow '));
    expect(got.every((l) => l.text.length > 20), isTrue);
  });

  testWidgets('注册后许可证页的数据源里能取到 Rust 依赖', (tester) async {
    final raw = File('assets/licenses/rust-third-party.txt').readAsStringSync();
    registerRustLicenses(bundle: _FakeBundle(raw));
    final names = <String>{};
    await for (final e in LicenseRegistry.licenses) {
      names.addAll(e.packages);
    }
    expect(names.any((n) => n.startsWith('snow ')), isTrue);
    expect(names, contains('PDFium'));
  });
}

class _FakeBundle extends CachingAssetBundle {
  _FakeBundle(this.text);
  final String text;
  @override
  Future<ByteData> load(String key) async => throw UnimplementedError();
  @override
  Future<String> loadString(String key, {bool cache = true}) async {
    if (key == 'assets/licenses/pdfium.txt') return File(key).readAsStringSync();
    expect(key, 'assets/licenses/rust-third-party.txt');
    return text;
  }
}
