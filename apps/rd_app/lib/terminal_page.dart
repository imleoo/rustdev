import 'package:flutter/gestures.dart';
import 'package:flutter/material.dart';
import 'package:shared_preferences/shared_preferences.dart';
import 'package:xterm/xterm.dart';

import 'projects_page.dart';
import 'remote_terminal.dart';
import 'src/rust/api/client.dart';
import 'terminal_link.dart';

class TerminalPage extends StatefulWidget {
  const TerminalPage({super.key, required this.remote, required this.title, this.project});
  final RemoteTerminal remote;
  final String title;
  final ProjectInfo? project;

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
  late ProjectInfo? _project = widget.project;
  final _view = GlobalKey<TerminalViewState>();
  PointerDownEvent? _down;
  TerminalLink? _hit;

  // xterm 4.0.0 的手势层只派发 onSingleTapUp，未调用 TerminalView.onTapUp。
  // 旁听短按，不与终端的滚动、长按选字和输入手势竞争。
  void _pointerDown(PointerDownEvent event) {
    final render = _view.currentState?.renderTerminal;
    if (_down != null || render == null || event.buttons != kPrimaryButton || _controller.selection != null) {
      _down = null;
      return;
    }
    final cell = render.getCellOffset(render.globalToLocal(event.position));
    _hit = TerminalLink.at(widget.remote.terminal.buffer, cell);
    _down = event;
  }

  void _pointerUp(PointerUpEvent event) {
    final down = _down;
    final hit = _hit;
    _down = null;
    if (down == null || down.pointer != event.pointer || hit == null ||
        event.timeStamp - down.timeStamp >= kLongPressTimeout || _controller.selection != null) {
      return;
    }
    _openFiles(link: hit);
  }

  Future<void> _openFiles({TerminalLink? link, bool switchProject = false}) async {
    _focus.unfocus();
    final remote = widget.remote;
    final nav = Navigator.of(context);
    var project = _project;
    if (project == null || switchProject) {
      project = await nav.push<ProjectInfo>(MaterialPageRoute(builder: (_) => ProjectsPage(remote: remote, pick: true)));
      if (!mounted || project == null) return;
      setState(() => _project = project);
    }
    final p = project;
    if (link == null) {
      await nav.push(MaterialPageRoute<void>(builder: (_) => Scaffold(
        appBar: AppBar(title: Text(p.name)),
        body: DirView(remote: remote, project: p.id, path: ''),
      )));
      return;
    }
    final path = link.relativeTo(p.name, p.relPath);
    if (path == null) {
      ScaffoldMessenger.of(context).showSnackBar(SnackBar(content: Text('无法在项目 ${p.name} 中定位该路径')));
      return;
    }
    await nav.push(MaterialPageRoute<void>(
      builder: (_) => projectFilePage(remote, p.id, path, line: link.line, column: link.column),
    ));
  }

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
          title: Text(widget.title, overflow: TextOverflow.ellipsis),
          actions: [
            IconButton(
              icon: const Icon(Icons.folder_open_outlined),
              tooltip: '项目文件',
              onPressed: () => _openFiles(),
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
            PopupMenuButton<int>(
              tooltip: '终端选项',
              onSelected: (value) {
                if (value == 0) {
                  _openFiles(switchProject: true);
                } else {
                  _stepFontSize(value.toDouble());
                }
              },
              itemBuilder: (_) => [
                PopupMenuItem(value: -1, enabled: _fontSize > _minFontSize, child: const Text('缩小字号（增加列数）')),
                PopupMenuItem(value: 1, enabled: _fontSize < _maxFontSize, child: const Text('放大字号')),
                if (_project != null) const PopupMenuItem(value: 0, child: Text('切换文件浏览项目')),
              ],
            ),
            ValueListenableBuilder<LinkState>(
              valueListenable: r.state,
              builder: (_, st, _) => Padding(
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
                child: Listener(
                  onPointerDown: _pointerDown,
                  onPointerMove: (event) {
                    final down = _down;
                    if (down != null && (event.position - down.position).distance > kTouchSlop) _down = null;
                  },
                  onPointerCancel: (_) => _down = null,
                  onPointerUp: _pointerUp,
                  child: TerminalView(
                    r.terminal,
                    key: _view,
                    controller: _controller,
                    focusNode: _focus,
                    autofocus: true,
                    deleteDetection: true,
                    textStyle: TerminalStyle(fontSize: _fontSize),
                  ),
                ),
              ),
              ValueListenableBuilder<int?>(
                valueListenable: r.exitCode,
                builder: (_, code, _) => code == null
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
          builder: (_, ctrl, _) => Row(children: [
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
