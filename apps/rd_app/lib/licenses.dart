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
  // re_highlight 的语法与主题译自 highlight.js，它的声明不会随 pub 包自动汇总
  LicenseRegistry.addLicense(() async* {
    yield const LicenseEntryWithLineBreaks(['highlight.js'], _highlightJsLicense);
  });
  // PDFium 是构建时下载的原生库，不是 pub 包，声明同样不会自动汇总；升级 pdfrx 时要跟着更新
  LicenseRegistry.addLicense(() async* {
    final raw = await (bundle ?? rootBundle).loadString('assets/licenses/pdfium.txt');
    yield LicenseEntryWithLineBreaks(const ['PDFium'], raw);
  });
  LicenseRegistry.addLicense(() async* {
    final raw = await (bundle ?? rootBundle).loadString(
      'assets/licenses/rust-third-party.txt',
    );
    for (final l in parseRustLicenses(raw)) {
      yield LicenseEntryWithLineBreaks(l.packages, l.text);
    }
  });
}

const _highlightJsLicense = '''
BSD 3-Clause License

Copyright (c) 2006, Ivan Sagalaev.
All rights reserved.

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions are met:

* Redistributions of source code must retain the above copyright notice, this
  list of conditions and the following disclaimer.

* Redistributions in binary form must reproduce the above copyright notice,
  this list of conditions and the following disclaimer in the documentation
  and/or other materials provided with the distribution.

* Neither the name of the copyright holder nor the names of its
  contributors may be used to endorse or promote products derived from
  this software without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS"
AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE
DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE LIABLE
FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL
DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR
SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER
CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY,
OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
''';
