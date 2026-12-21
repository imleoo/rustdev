import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';

/// 资源里每段许可证之间的分隔线（80 个减号），由 `scripts/gen-third-party.sh` 生成。
const _sep =
    '--------------------------------------------------------------------------------';

/// 一段许可证：用到它的 Rust crate 和许可证全文。
@visibleForTesting
class RustLicense {
  const RustLicense(this.packages, this.text);
  final List<String> packages;
  final String text;
}

/// 解析 `assets/licenses/rust-third-party.txt`：每段第一行是 crate 列表（逗号分隔），空一行后是全文。
@visibleForTesting
List<RustLicense> parseRustLicenses(String raw) {
  final out = <RustLicense>[];
  for (final block in raw.split(_sep)) {
    final b = block.trim();
    if (b.isEmpty) continue;
    final nl = b.indexOf('\n');
    final head = nl < 0 ? b : b.substring(0, nl);
    final text = nl < 0 ? '' : b.substring(nl + 1).trim();
    final pkgs = head
        .split(',')
        .map((e) => e.trim())
        .where((e) => e.isNotEmpty)
        .toList();
    if (pkgs.isEmpty || text.isEmpty) continue;
    out.add(RustLicense(pkgs, text));
  }
  return out;
}

/// 把 Rust 核心依赖的许可证并进 Flutter 的许可证页（Dart 依赖由 Flutter 自动汇总）。
void registerRustLicenses({AssetBundle? bundle}) {
  LicenseRegistry.addLicense(() async* {
    final raw = await (bundle ?? rootBundle).loadString(
      'assets/licenses/rust-third-party.txt',
    );
    for (final l in parseRustLicenses(raw)) {
      yield LicenseEntryWithLineBreaks(l.packages, l.text);
    }
  });
}
