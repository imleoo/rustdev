import 'package:flutter_test/flutter_test.dart';
import 'package:rd_app/terminal_text.dart';
import 'package:xterm/xterm.dart';

void main() {
  Terminal terminal(String output) => Terminal()
    ..resize(10, 5)
    ..write(output);

  test('光标跳过的格子是空格，中文的后半格不是', () {
    expect(terminalText(terminal('中文\x1b[2Cok').buffer), '中文  ok');
  });

  test('软换行拼回一行，硬换行保留，底部空行去掉', () {
    expect(terminalText(terminal('abcdefghijklm\r\n\r\nx').buffer), 'abcdefghijklm\n\nx');
  });

  test('只取选区', () {
    final buffer = terminal('first\r\nsecond').buffer;
    expect(terminalText(buffer, BufferRangeLine(CellOffset(2, 0), CellOffset(3, 1))), 'rst\nsec');
  });
}
