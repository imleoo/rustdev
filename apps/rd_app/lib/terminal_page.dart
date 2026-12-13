import 'package:flutter/material.dart';
import 'package:shared_preferences/shared_preferences.dart';
import 'package:xterm/xterm.dart';

import 'remote_terminal.dart';

class TerminalPage extends StatefulWidget {
  const TerminalPage({super.key, required this.remote, required this.title});
  final RemoteTerminal remote;
  final String title;

  @override
  State<TerminalPage> createState() => _TerminalPageState();
}

class _TerminalPageState extends State<TerminalPage> {
  static const _prefFontSize = 'terminal_font_size';
  static const double _defaultFontSize = 12.0;
  static const double _minFontSize = 8.0;
  static const double _maxFontSize = 20.0;

  final _controller = TerminalController();
  final _focus = FocusNode();
  double _fontSize = _defaultFontSize;

  @override
  void initState() {
    super.initState();
    _loadFontSize();
  }

  Future<void> _loadFontSize() async {
    final prefs = await SharedPreferences.getInstance();
    final saved = prefs.getDouble(_prefFontSize);
    if (saved != null && mounted) {
      setState(() => _fontSize = saved.clamp(_minFontSize, _maxFontSize));
    }
  }

  Future<void> _stepFontSize(double delta) async {
    final next = (_fontSize + delta).clamp(_minFontSize, _maxFontSize);
    if (next == _fontSize) return;
    setState(() => _fontSize = next);
    final prefs = await SharedPreferences.getInstance();
    await prefs.setDouble(_prefFontSize, next);
  }

  @override
  void dispose() {
    _controller.dispose();
    _focus.dispose();
    super.dispose();
  }

  Future<bool> _leave() async {
    widget.remote.detach(); // 只摘除，会话在宿主机上继续运行
    return true;
  }

  @override
  Widget build(BuildContext context) {
    final r = widget.remote;
    return PopScope(
      onPopInvokedWithResult: (didPop, _) {
        if (didPop) _leave();
      },
      child: Scaffold(
        backgroundColor: Colors.black,
        appBar: AppBar(
          title: Text(widget.title),
          actions: [
            IconButton(
              icon: const Icon(Icons.text_decrease),
              tooltip: '缩小字号（增加列数）',
              onPressed: _fontSize <= _minFontSize ? null : () => _stepFontSize(-1.0),
            ),
            IconButton(
              icon: const Icon(Icons.text_increase),
              tooltip: '放大字号',
              onPressed: _fontSize >= _maxFontSize ? null : () => _stepFontSize(1.0),
            ),
            // 软键盘会占掉大半屏幕：需要通读输出时收起，要输入时再唤出
            IconButton(
              icon: const Icon(Icons.keyboard),
              tooltip: '收起 / 唤出键盘',
              onPressed: () {
                if (_focus.hasFocus) {
                  _focus.unfocus();
                } else {
                  _focus.requestFocus();
                }
              },
            ),
            ValueListenableBuilder<LinkState>(
              valueListenable: r.state,
              builder: (_, st, __) => Padding(
                padding: const EdgeInsets.only(right: 12),
                child: Center(child: _StateDot(st)),
              ),
            ),
          ],
        ),
        body: SafeArea(
          child: Column(
            children: [
              Expanded(
                child: TerminalView(
                  r.terminal,
                  controller: _controller,
                  focusNode: _focus,
                  autofocus: true,
                  deleteDetection: true,
                  textStyle: TerminalStyle(fontSize: _fontSize),
                ),
              ),
              ValueListenableBuilder<int?>(
                valueListenable: r.exitCode,
                builder: (_, code, __) => code == null
                    ? const SizedBox.shrink()
                    : Container(
                        width: double.infinity,
                        color: Colors.red.shade900,
                        padding: const EdgeInsets.all(8),
                        child: Text('会话已结束，退出码 $code', style: const TextStyle(color: Colors.white)),
                      ),
              ),
              _ShortcutBar(remote: r),
            ],
          ),
        ),
      ),
    );
  }
}

class _StateDot extends StatelessWidget {
  const _StateDot(this.state);
  final LinkState state;

  @override
  Widget build(BuildContext context) {
    final (color, label) = switch (state) {
      LinkState.connected => (Colors.greenAccent, '已连接'),
      LinkState.reconnecting => (Colors.orangeAccent, '重连中'),
      LinkState.connecting => (Colors.orangeAccent, '连接中'),
      _ => (Colors.redAccent, '已断开'),
    };
    return Row(mainAxisSize: MainAxisSize.min, children: [
      Icon(Icons.circle, size: 10, color: color),
      const SizedBox(width: 6),
      Text(label, style: const TextStyle(fontSize: 12)),
    ]);
  }
}

/// 手机软键盘没有的按键：Esc、Tab、Ctrl、方向键，以及 CLI 工具里最常用的确认键。
class _ShortcutBar extends StatelessWidget {
  const _ShortcutBar({required this.remote});
  final RemoteTerminal remote;

  Widget _btn(String label, VoidCallback onTap, {bool active = false}) => Padding(
        padding: const EdgeInsets.symmetric(horizontal: 3, vertical: 4),
        child: Material(
          color: active ? Colors.indigoAccent : Colors.grey.shade800,
          borderRadius: BorderRadius.circular(6),
          child: InkWell(
            borderRadius: BorderRadius.circular(6),
            onTap: onTap,
            child: Container(
              constraints: const BoxConstraints(minWidth: 44, minHeight: 40),
              alignment: Alignment.center,
              padding: const EdgeInsets.symmetric(horizontal: 10),
              child: Text(label, style: const TextStyle(color: Colors.white, fontSize: 14)),
            ),
          ),
        ),
      );

  @override
  Widget build(BuildContext context) {
    final r = remote;
    return Container(
      color: Colors.grey.shade900,
      child: SingleChildScrollView(
        scrollDirection: Axis.horizontal,
        child: ValueListenableBuilder<bool>(
          valueListenable: r.ctrlArmed,
          builder: (_, ctrl, __) => Row(children: [
            _btn('Esc', () => r.key(TerminalKey.escape)),
            _btn('Tab', () => r.key(TerminalKey.tab)),
            _btn('Ctrl', r.toggleCtrl, active: ctrl),
            _btn('^C', () => r.key(TerminalKey.keyC, ctrl: true)),
            _btn('^D', () => r.key(TerminalKey.keyD, ctrl: true)),
            _btn('↑', () => r.key(TerminalKey.arrowUp)),
            _btn('↓', () => r.key(TerminalKey.arrowDown)),
            _btn('←', () => r.key(TerminalKey.arrowLeft)),
            _btn('→', () => r.key(TerminalKey.arrowRight)),
            _btn('Enter', () => r.key(TerminalKey.enter)),
            _btn('y', () => r.sendText('y')),
            _btn('n', () => r.sendText('n')),
            _btn('/', () => r.sendText('/')),
            _btn('-', () => r.sendText('-')),
            _btn('|', () => r.sendText('|')),
            _btn('~', () => r.sendText('~')),
            _btn('PgUp', () => r.key(TerminalKey.pageUp)),
            _btn('PgDn', () => r.key(TerminalKey.pageDown)),
          ]),
        ),
      ),
    );
  }
}
