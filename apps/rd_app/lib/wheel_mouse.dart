import 'package:xterm/xterm.dart';

/// 修正 xterm 4.0.0 的滚轮按钮号：它发 68/69（64+4、64+5），多出的 4 是 Shift 修饰位，
/// Claude Code 等全屏程序会当成 Shift+滚轮而不滚动。协议值是上 64、下 65。
/// 其余鼠标事件仍交给库的默认处理。
class WheelMouseHandler implements TerminalMouseHandler {
  const WheelMouseHandler();

  @override
  String? call(TerminalMouseEvent event) {
    final button = switch (event.button) {
      TerminalMouseButton.wheelUp => 64,
      TerminalMouseButton.wheelDown => 65,
      _ => null,
    };
    // 程序没开滚轮上报时返回 null，由终端视图改发方向键
    if (button == null || !event.state.mouseMode.reportScroll) return defaultMouseHandler(event);
    final x = event.position.x + 1;
    final y = event.position.y + 1;
    return switch (event.state.mouseReportMode) {
      MouseReportMode.sgr => '\x1b[<$button;$x;${y}M',
      MouseReportMode.urxvt => '\x1b[${32 + button};$x;${y}M',
      // 传统编码的坐标是单个字符；超过 95 会被编码成两个字节，截到边界
      MouseReportMode.normal || MouseReportMode.utf => '\x1b[M${String.fromCharCodes([32 + button, 32 + x.clamp(1, 95), 32 + y.clamp(1, 95)])}',
    };
  }
}
