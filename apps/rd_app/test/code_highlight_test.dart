// 代码高亮：文字内容一字不差、认不出或太大时退回纯文本、定位叠加、Markdown 代码块。
import 'dart:convert';
import 'dart:typed_data';

import 'package:flutter/material.dart';
import 'package:flutter_markdown_plus/flutter_markdown_plus.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:rd_app/code_highlight.dart';
import 'package:rd_app/projects_page.dart';
import 'package:rd_app/remote_terminal.dart';
import 'package:rd_app/src/rust/api/client.dart';

class _Files extends RemoteTerminal {
  _Files() : super(params: const ConnectParams(serverUrl: '', hostPublicHex: '', keyPath: ''));

  @override
  Future<HostEvent_File> readFile(String project, String path) async {
    final data = Uint8List.fromList(utf8.encode('// 头\nfn main() {}\n'));
    return HostEvent_File(project: project, path: path, size: BigInt.from(data.length), truncated: false, binary: false, data: data, rev: 'r');
  }
}

/// 文本与最终生效颜色的列表。
List<(String, Color?)> runs(InlineSpan span, [TextStyle inherited = const TextStyle()]) {
  final s = span as TextSpan;
  final style = inherited.merge(s.style);
  return [
    if (s.text != null) (s.text!, style.color),
    for (final c in s.children ?? const <InlineSpan>[]) ...runs(c, style),
  ];
}

Color? colorOf(InlineSpan span, String text) => runs(span).firstWhere((r) => r.$1 == text).$2;

void main() {
  test('按文件名与围栏标记识别语言，认不出返回 null', () {
    expect(languageForPath('src/main.RS'), 'rust');
    expect(languageForPath('Cargo.toml'), 'ini');
    expect(languageForPath('build/Dockerfile.linux'), 'dockerfile');
    expect(languageForPath('Makefile'), 'makefile');
    expect(languageForPath('README'), isNull);
    expect(languageForPath('a.unknown'), isNull);
    expect(languageForTag('tsx'), 'typescript');
    expect(languageForTag('brainfuck'), isNull);
  });

  test('每种登记的语法都能跑，文字内容与原文一致', () {
    const sample = '# t\n<a b="1">x</a>\nfn main() { let s = "中文😀"; } // c\nSELECT * FROM t;\n\tkey: value\n';
    for (final tag in ['rust', 'dart', 'python', 'go', 'javascript', 'typescript', 'java', 'kotlin', 'swift', 'c', 'cpp', 'csharp', 'bash', 'powershell', 'json', 'yaml', 'ini', 'xml', 'css', 'scss', 'sql', 'markdown', 'dockerfile', 'makefile', 'gradle', 'protobuf', 'diff']) {
      expect(languageForTag(tag), tag);
      expect(highlightCode(sample, tag).toPlainText(), sample, reason: tag);
    }
  });

  test('关键字上色；语言未知或超过上限时是没有样式的单段文本', () {
    final span = highlightCode('fn main() {}', 'rust');
    expect(colorOf(span, 'fn'), isNotNull);
    for (final plain in [highlightCode('fn main() {}', null), highlightCode('fn x() {}\n' * 7000, 'rust')]) {
      expect(plain.children, isNull);
      expect(plain.style, isNull);
    }
  });

  test('定位样式叠加在已上色的文本上，区间可以跨多个片段', () {
    const code = 'fn a() {}\nfn main() {}\n';
    final marked = markRanges(highlightCode(code, 'rust'), [
      (from: 10, to: 22, style: const TextStyle(backgroundColor: Colors.blue)),
      (from: 13, to: 14, style: const TextStyle(backgroundColor: Colors.red)),
    ]);
    expect(marked.toPlainText(), code);
    String where(Color c) => marked.children!.cast<TextSpan>().where((s) => s.style?.backgroundColor == c).map((s) => s.text).join();
    expect(where(Colors.blue), 'fn ain() {}');
    expect(where(Colors.red), 'm');
    expect(colorOf(marked, 'fn'), isNotNull);
  });

  testWidgets('Markdown：带标记的代码块上色，不带标记的不上色，行内代码不变', (t) async {
    await t.pumpWidget(MaterialApp(
      home: Scaffold(
        body: MarkdownBody(
          data: '用 `inline` 代码\n\n```rust\nfn main() {}\n```\n\n```\nfn plain() {}\n```\n',
          builders: {'pre': CodeBlockBuilder(style: const TextStyle(fontFamily: 'monospace'), padding: EdgeInsets.zero)},
        ),
      ),
    ));
    final spans = t.widgetList<RichText>(find.byType(RichText)).map((w) => w.text).toList();
    InlineSpan containing(String s) => spans.firstWhere((x) => x.toPlainText().contains(s));
    expect(colorOf(containing('fn main'), 'fn'), isNot(colorOf(containing('fn plain'), 'fn plain() {}')));
    expect(containing('fn plain').toPlainText(), 'fn plain() {}');
    expect(containing('inline').toPlainText(), '用 inline 代码');
  });

  testWidgets('文件页按扩展名上色，带行列定位时同样上色并标出目标', (t) async {
    final remote = _Files();
    await t.pumpWidget(MaterialApp(home: FilePage(remote: remote, project: 'p', path: 'a.rs')));
    await t.pumpAndSettle();
    final plain = t.widget<SelectableText>(find.byType(SelectableText)).textSpan!;
    expect(colorOf(plain, 'fn'), isNotNull);

    await t.pumpWidget(MaterialApp(home: FilePage(key: UniqueKey(), remote: remote, project: 'p', path: 'a.rs', line: 2, column: 4)));
    await t.pumpAndSettle();
    final span = t.widgetList<RichText>(find.byType(RichText)).map((w) => w.text).firstWhere((x) => x.toPlainText().startsWith('// 头'));
    final all = <TextSpan>[];
    span.visitChildren((x) { all.add(x as TextSpan); return true; });
    final colors = Theme.of(t.element(find.byType(FilePage))).colorScheme;
    expect(all.where((x) => x.style?.backgroundColor == colors.primary).map((x) => x.text).join(), 'm');
    expect(all.where((x) => x.style?.backgroundColor == colors.primaryContainer).map((x) => x.text).join(), 'fn ain() {}');
    expect(all.where((x) => x.text == '// 头').single.style?.color, isNotNull);
  });
}
