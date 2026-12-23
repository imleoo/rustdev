// 语法高亮：文件页与 Markdown 代码块共用。对高亮库的调用都收在这个文件里。
import 'package:flutter/material.dart';
import 'package:markdown/markdown.dart' as md;
import 'package:flutter_markdown_plus/flutter_markdown_plus.dart';
import 'package:re_highlight/languages/bash.dart';
import 'package:re_highlight/languages/c.dart';
import 'package:re_highlight/languages/cpp.dart';
import 'package:re_highlight/languages/csharp.dart';
import 'package:re_highlight/languages/css.dart';
import 'package:re_highlight/languages/dart.dart';
import 'package:re_highlight/languages/diff.dart';
import 'package:re_highlight/languages/dockerfile.dart';
import 'package:re_highlight/languages/go.dart';
import 'package:re_highlight/languages/gradle.dart';
import 'package:re_highlight/languages/ini.dart';
import 'package:re_highlight/languages/java.dart';
import 'package:re_highlight/languages/javascript.dart';
import 'package:re_highlight/languages/json.dart';
import 'package:re_highlight/languages/kotlin.dart';
import 'package:re_highlight/languages/makefile.dart';
import 'package:re_highlight/languages/markdown.dart';
import 'package:re_highlight/languages/powershell.dart';
import 'package:re_highlight/languages/protobuf.dart';
import 'package:re_highlight/languages/python.dart';
import 'package:re_highlight/languages/rust.dart';
import 'package:re_highlight/languages/scss.dart';
import 'package:re_highlight/languages/sql.dart';
import 'package:re_highlight/languages/swift.dart';
import 'package:re_highlight/languages/typescript.dart';
import 'package:re_highlight/languages/xml.dart';
import 'package:re_highlight/languages/yaml.dart';
import 'package:re_highlight/re_highlight.dart';
import 'package:re_highlight/styles/atom-one-dark.dart';

/// 超过这个字符数按纯文本显示：高亮与排版都在界面线程上做。
const maxHighlightChars = 64 * 1024;

/// 只逐个注册常用语法，不引 `all.dart`，免得把近两百种语法打进安装包。
final _grammars = <String, Mode>{
  'rust': langRust,
  'dart': langDart,
  'python': langPython,
  'go': langGo,
  'javascript': langJavascript,
  'typescript': langTypescript,
  'java': langJava,
  'kotlin': langKotlin,
  'swift': langSwift,
  'c': langC,
  'cpp': langCpp,
  'csharp': langCsharp,
  'bash': langBash,
  'powershell': langPowershell,
  'json': langJson,
  'yaml': langYaml,
  'ini': langIni,
  'xml': langXml,
  'css': langCss,
  'scss': langScss,
  'sql': langSql,
  'markdown': langMarkdown,
  'dockerfile': langDockerfile,
  'makefile': langMakefile,
  'gradle': langGradle,
  'protobuf': langProtobuf,
  'diff': langDiff,
};

final Highlight _highlight = Highlight()..registerLanguages(_grammars);

/// 扩展名或围栏标记到语法名；与语法同名的不用列。
const _aliases = <String, String>{
  'rs': 'rust', 'py': 'python', 'js': 'javascript', 'mjs': 'javascript', 'cjs': 'javascript', 'jsx': 'javascript',
  'ts': 'typescript', 'tsx': 'typescript', 'kt': 'kotlin', 'kts': 'kotlin', 'h': 'c', 'cc': 'cpp', 'cxx': 'cpp', 'hpp': 'cpp', 'c++': 'cpp',
  'cs': 'csharp', 'sh': 'bash', 'zsh': 'bash', 'shell': 'bash', 'ps1': 'powershell', 'yml': 'yaml', 'toml': 'ini',
  'html': 'xml', 'htm': 'xml', 'svg': 'xml', 'plist': 'xml', 'md': 'markdown', 'markdown': 'markdown', 'mk': 'makefile',
  'proto': 'protobuf', 'patch': 'diff', 'golang': 'go',
};

/// 围栏标记或扩展名对应的语法名；不认识的返回 null（不做自动猜测：慢，而且经常猜错）。
String? languageForTag(String tag) {
  final t = tag.toLowerCase();
  if (_grammars.containsKey(t)) return t;
  return _aliases[t];
}

String? languageForPath(String path) {
  final name = path.split('/').last.toLowerCase();
  if (name == 'dockerfile' || name.startsWith('dockerfile.')) return 'dockerfile';
  if (name == 'makefile' || name == 'gnumakefile') return 'makefile';
  final dot = name.lastIndexOf('.');
  return dot < 0 ? null : languageForTag(name.substring(dot + 1));
}

/// 上色后的文本，纯文字内容与 [code] 完全一致；语法未知、内容过大或解析失败时原样返回。
TextSpan highlightCode(String code, String? language) {
  if (language == null || code.length > maxHighlightChars) return TextSpan(text: code);
  try {
    final renderer = TextSpanRenderer(null, atomOneDarkTheme);
    _highlight.highlight(code: code, language: language).render(renderer);
    final span = renderer.span;
    // 列号定位按原文偏移计算，少一个字符都会错位
    if (span != null && span.toPlainText() == code) return span;
  } catch (e) {
    debugPrint('highlight $language failed: $e');
  }
  return TextSpan(text: code);
}

/// 把 [marks] 的样式叠加到对应的 UTF-16 区间上（后面的覆盖前面的），用于在已上色的文本上画定位行和列。
TextSpan markRanges(TextSpan root, List<({int from, int to, TextStyle style})> marks) {
  final runs = <TextSpan>[];
  var offset = 0;
  void walk(InlineSpan span, TextStyle inherited) {
    if (span is! TextSpan) return;
    final style = inherited.merge(span.style);
    final text = span.text;
    if (text != null && text.isNotEmpty) {
      final end = offset + text.length;
      final cuts = <int>{offset, end};
      for (final m in marks) {
        if (m.from > offset && m.from < end) cuts.add(m.from);
        if (m.to > offset && m.to < end) cuts.add(m.to);
      }
      final points = cuts.toList()..sort();
      for (var i = 0; i + 1 < points.length; i++) {
        var piece = style;
        for (final m in marks) {
          if (points[i] >= m.from && points[i + 1] <= m.to) piece = piece.merge(m.style);
        }
        runs.add(TextSpan(text: text.substring(points[i] - offset, points[i + 1] - offset), style: piece));
      }
      offset = end;
    }
    for (final child in span.children ?? const <InlineSpan>[]) {
      walk(child, style);
    }
  }

  walk(root, const TextStyle());
  return TextSpan(children: runs);
}

/// Markdown 的围栏代码块：按围栏标记上色。挂在 `pre` 上，行内代码不受影响。
class CodeBlockBuilder extends MarkdownElementBuilder {
  CodeBlockBuilder({required this.style, required this.padding});
  final TextStyle? style;
  final EdgeInsets? padding;

  @override
  Widget? visitElementAfterWithContext(BuildContext context, md.Element element, TextStyle? preferredStyle, TextStyle? parentStyle) {
    final child = element.children?.firstOrNull;
    final tag = child is md.Element ? child.attributes['class'] ?? '' : '';
    final code = element.textContent.replaceFirst(RegExp(r'\n$'), '');
    final language = tag.startsWith('language-') ? languageForTag(tag.substring('language-'.length)) : null;
    // 代码自带的底色由外层的代码块样式给出，这里不能沿用行内代码的底色
    return SingleChildScrollView(
      scrollDirection: Axis.horizontal,
      padding: padding,
      child: Text.rich(TextSpan(style: style?.copyWith(backgroundColor: Colors.transparent), children: [highlightCode(code, language)])),
    );
  }
}
