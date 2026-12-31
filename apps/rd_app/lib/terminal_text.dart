import 'package:xterm/xterm.dart';

/// 终端缓冲区（或其中一段选区）的纯文本。
///
/// 不用 [Buffer.getText]：它会丢掉从没写过字符的单元格，而 AI CLI 常靠移动光标代替输出空格，
/// 复制出来单词会粘在一起。软换行的行拼回一行，每个逻辑行去掉行尾空白。
String terminalText(Buffer buffer, [BufferRange? range]) {
  final segments = (range ??
          BufferRangeLine(CellOffset(0, 0), CellOffset(buffer.viewWidth, buffer.height - 1)))
      .normalized
      .toSegments();
  final lines = <String>[];
  final line = StringBuffer();
  var first = true;
  for (final segment in segments) {
    if (segment.line < 0 || segment.line >= buffer.height) continue;
    final cells = buffer.lines[segment.line];
    if (!first && !cells.isWrapped) {
      lines.add(line.toString().trimRight());
      line.clear();
    }
    first = false;
    final from = (segment.start ?? 0).clamp(0, cells.length);
    final to = (segment.end ?? cells.length).clamp(0, cells.length);
    for (var i = from; i < to; i++) {
      final code = cells.getCodePoint(i);
      if (code != 0) {
        line.writeCharCode(code);
      } else if (i == 0 || cells.getWidth(i - 1) != 2) {
        line.write(' '); // 宽字符的后半格不算空格
      }
    }
  }
  lines.add(line.toString().trimRight());
  // 屏幕底部没用到的空行
  while (lines.isNotEmpty && lines.last.isEmpty) {
    lines.removeLast();
  }
  return lines.join('\n');
}
