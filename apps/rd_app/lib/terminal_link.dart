import 'package:xterm/xterm.dart';

/// 终端输出里的文件位置，行、列从 1 开始。路径尚未绑定到项目。
class TerminalLink {
  const TerminalLink(this.path, {this.line, this.column});

  final String path;
  final int? line;
  final int? column;

  static final _drive = RegExp(r'^[A-Za-z]:/');
  static final _location = RegExp(r'(?::(\d+)(?::(\d+))?|#L(\d+)(?:C(\d+))?)$');
  static final _delimiter = RegExp(r'''[\s"'`<>\[\](){}|,;*，。；：（）【】“”‘’│]''');
  static final _extension = RegExp(r'^[a-zA-Z0-9]{1,12}$');

  /// 只在点按时读取当前逻辑行。软折行连续，硬换行和光标移动留下的空格分隔路径。
  static TerminalLink? at(Buffer buffer, CellOffset cell) {
    final lines = buffer.lines;
    if (cell.y < 0 || cell.y >= lines.length || cell.x < 0 || cell.x >= lines[cell.y].length) return null;
    var start = cell.y;
    while (start > 0 && lines[start].isWrapped) {
      start--;
    }
    final text = StringBuffer();
    int? index;
    for (var y = start; y < lines.length && (y == start || lines[y].isWrapped); y++) {
      final row = lines[y];
      for (var x = 0; x < row.length;) {
        final width = row.getWidth(x) == 2 ? 2 : 1;
        if (y == cell.y && x <= cell.x && cell.x < x + width) index = text.length;
        final code = row.getCodePoint(x);
        text.writeCharCode(code == 0 ? 32 : code);
        x += width;
      }
    }
    if (index == null) return null;
    final s = text.toString();
    var left = index;
    var right = index;
    while (left > 0 && !_delimiter.hasMatch(s[left - 1])) {
      left--;
    }
    while (right < s.length && !_delimiter.hasMatch(s[right])) {
      right++;
    }
    while (right > left && '.:!?'.contains(s[right - 1])) {
      right--;
    }
    if (index >= right) return null;
    return _parse(s.substring(left, right));
  }

  static TerminalLink? _parse(String token) {
    final loc = _location.firstMatch(token);
    final line = int.tryParse(loc?[1] ?? loc?[3] ?? '');
    final column = int.tryParse(loc?[2] ?? loc?[4] ?? '');
    if (line == 0 || column == 0) return null;
    var path = token.substring(0, loc?.start).replaceAll('\\', '/');
    if (path.startsWith('file:///')) {
      // Uri.parse 会先消去 ..，这里必须在规范化前检查原始路径。
      try {
        path = Uri.decodeComponent(path.substring('file://'.length)).replaceAll('\\', '/');
      } on FormatException {
        return null;
      } on ArgumentError {
        return null;
      }
      if (path.startsWith('/') && _drive.hasMatch(path.substring(1))) path = path.substring(1);
    }
    final bare = path.replaceFirst(_drive, '');
    if (bare.contains(RegExp(r'[:@?#\x00-\x1f]')) || path.contains('//') || path.endsWith('/') || path.startsWith('~/')) {
      return null;
    }
    if (RegExp(r'^/[^/]+$|^[\d/]+$').hasMatch(path)) return null; // CLI 斜杠命令和进度计数
    final parts = path.split('/');
    if (parts.contains('..') || parts.last == '.') return null;
    if (parts.length == 1 && !const {'Makefile', 'Dockerfile', 'LICENSE', 'README'}.contains(path)) {
      final dot = path.lastIndexOf('.');
      final ext = path.substring(dot + 1);
      if (dot < 0 || !_extension.hasMatch(ext) || !ext.contains(RegExp('[a-zA-Z]'))) return null;
      if (ext.length == 1 && line == null && !const {'c', 'h', 'm', 's', 'r'}.contains(ext.toLowerCase())) return null;
    }
    return TerminalLink(path, line: line, column: column);
  }

  /// 宿主机只公开项目相对目录。绝对路径必须含唯一匹配的完整项目目录段，
  /// 只把其后的相对路径交给原有的项目文件接口，不能直接读取绝对路径。
  String? relativeTo(String projectName, String projectDir) {
    var relative = path;
    if (path.startsWith('/') || _drive.hasMatch(path)) {
      final folder = projectDir == '.' ? projectName : projectDir;
      final marker = '/$folder/';
      final start = path.indexOf(marker);
      if (start < 0 || start != path.lastIndexOf(marker)) return null;
      relative = path.substring(start + marker.length);
    }
    final parts = relative.split('/')..removeWhere((p) => p == '.');
    if (parts.isEmpty || parts.contains('') || parts.contains('..')) return null;
    return parts.join('/');
  }
}
