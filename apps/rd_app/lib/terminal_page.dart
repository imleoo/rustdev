import 'package:flutter/gestures.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:shared_preferences/shared_preferences.dart';
import 'package:xterm/xterm.dart';

import 'clipboard_image.dart';
import 'projects_page.dart';
import 'remote_terminal.dart';
import 'src/rust/api/client.dart';
import 'terminal_link.dart';
import 'terminal_text.dart';
import 'terminal_text_page.dart';
import 'theme.dart';
import 'cli_icon.dart';
import 'i18n.dart';

class TerminalPage extends StatefulWidget {
  const TerminalPage({super.key, required this.remote, required this.title, required this.tool, this.project});
  final RemoteTerminal remote;
  final String title;
  /// 会话里启动的工具名，标题栏据此显示 logo
  final String tool;
  final ProjectInfo? project;

  @override
  State<TerminalPage> createState() => _TerminalPageState();
}

class _TerminalPageState extends State<TerminalPage> with WidgetsBindingObserver {
  static const _prefFontSize = 'terminal_font_size';
  static const double _defaultFontSize = 12.0;
  static const double _minFontSize = 8.0;
  static const double _maxFontSize = 20.0;

  final _controller = TerminalController();
  final _focus = FocusNode();
  final _composerFocus = FocusNode();
  final _composerController = TextEditingController();
  double _fontSize = _defaultFontSize;
  late ProjectInfo? _project = widget.project;
  final _view = GlobalKey<TerminalViewState>();
  final _scroll = ScrollController();
  /// 翻页请求发出前的滚动位置；分页内容插进顶部后据此保持当前阅读位置
  double? _prependOldMax;
  double? _prependOldOffset;
  PointerDownEvent? _down;
  TerminalLink? _hit;
  bool _composerOpen = false;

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

  Future<void> _copySelection() async {
    final selection = _controller.selection;
    if (selection == null) return;
    final text = terminalText(widget.remote.terminal.buffer, selection);
    _controller.clearSelection();
    if (text.isEmpty) {
      _snack(tr('选中的是空白内容', 'The selection is blank'));
      return;
    }
    await Clipboard.setData(ClipboardData(text: text));
    if (mounted) _snack(tr('已复制', 'Copied'));
  }

  Future<void> _openText() async {
    _focus.unfocus();
    _controller.clearSelection();
    final text = terminalText(widget.remote.terminal.buffer);
    await Navigator.of(context).push(MaterialPageRoute<void>(builder: (_) => TerminalTextPage(text: text)));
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
      ScaffoldMessenger.of(context).showSnackBar(SnackBar(content: Text(tr('无法在项目 ${p.name} 中定位该路径', 'Cannot locate that path in project ${p.name}'))));
      return;
    }
    await nav.push(MaterialPageRoute<void>(
      builder: (_) => projectFilePage(remote, p.id, path, line: link.line, column: link.column),
    ));
  }

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
    _loadFontSize();
    widget.remote.inputDropped.addListener(_onInputDropped);
    widget.remote.historyPrependTick.addListener(_onHistoryPrepend);
    // 这一页是为最近一次“进入会话”的请求打开的；只认领它自己的失败，别的页面、已经放弃的请求的失败与它无关
    _myOp = widget.remote.lastEnterId;
    widget.remote.flowFailures.addListener(_onFlowFailure);
    // 失败可能在页面建好之前就发生了（比如连接刚好断开）：先看一眼
    WidgetsBinding.instance.addPostFrameCallback((_) => _onFlowFailure());
  }

  int _myOp = 0;
  bool _failureHandled = false;

  /// 挂接或新建会话失败（会话已不存在、数量达到上限、连接中断时新建结果未知…）：页面没有可输入的会话，
  /// 说明原因并回到列表，不停留在一个不断丢弃输入的终端页。
  void _onFlowFailure() {
    if (!mounted || _failureHandled) return;
    final failure = widget.remote.failureFor(_myOp);
    if (failure == null) return;
    _failureHandled = true;
    ScaffoldMessenger.of(context)
      ..hideCurrentSnackBar()
      ..showSnackBar(SnackBar(content: Text(tr('无法进入会话：$failure', 'Cannot open the session: $failure')), duration: const Duration(seconds: 5)));
    _needExit = true;
    _exitIfOnTop();
  }

  bool _needExit = false;

  /// 只有这一页在最上层才退出：上面还压着文件页之类时，弹的是别人，不能误关；
  /// 等上面的页面关掉、这一页重新成为最上层时（build 会再来调用一次）补做。
  void _exitIfOnTop() {
    if (!_needExit || !mounted) return;
    if (ModalRoute.of(context)?.isCurrent ?? false) {
      _needExit = false;
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (!mounted) return;
        // 调度到这一帧之间用户可能已经自己返回、或又打开了别的页面：再确认一次这一页仍在最上层，否则会误弹别人
        final route = ModalRoute.of(context);
        if (route?.isCurrent ?? false) {
          Navigator.of(context).maybePop();
        } else if (route?.isActive ?? false) {
          _needExit = true; // 还没退出，等重新成为最上层时再做
        }
      });
    }
  }

  void _onInputDropped() {
    if (!mounted) return;
    ScaffoldMessenger.of(context)
      ..hideCurrentSnackBar()
      ..showSnackBar(SnackBar(content: Text(tr('连接中断，这次输入没有发送', 'Connection lost; that input was not sent')), duration: Duration(seconds: 2)));
  }

  /// 用户向上翻到顶附近时，再向宿主机拉取一页更早的历史。
  void _maybeLoadOlderHistory() {
    final remote = widget.remote;
    if (!remote.hasOlderHistory.value || remote.historyLoading.value) return;
    if (_scroll.hasClients) {
      _prependOldMax = _scroll.position.maxScrollExtent;
      _prependOldOffset = _scroll.offset;
    }
    if (!remote.loadOlderHistory()) {
      _prependOldMax = null;
      _prependOldOffset = null;
    }
  }

  bool _onScrollNotification(ScrollNotification n) {
    // 只在用户真的滚动/拖到头时触发；初始布局或新输出到达不算翻页动作
    if (n is ScrollUpdateNotification || n is OverscrollNotification) {
      if (n.metrics.pixels <= 80) _maybeLoadOlderHistory();
    }
    return false;
  }

  void _onHistoryPrepend() {
    final oldMax = _prependOldMax;
    final oldOffset = _prependOldOffset;
    _prependOldMax = null;
    _prependOldOffset = null;
    if (oldMax == null || oldOffset == null) return;
    // 更早的历史插在顶部：把滚动位置往下推同样的高度，让用户还看着原来那一行。
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted || !_scroll.hasClients) return;
      final max = _scroll.position.maxScrollExtent;
      final added = max - oldMax;
      if (added <= 0) return;
      final target = (oldOffset + added).clamp(0.0, max).toDouble();
      _scroll.jumpTo(target);
    });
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
  void didChangeAppLifecycleState(AppLifecycleState state) {
    // 回到前台时正看着的会话已经算看过了，清掉它在列表里的待确认标记
    if (state == AppLifecycleState.resumed) widget.remote.markShownSeen();
  }

  @override
  void dispose() {
    WidgetsBinding.instance.removeObserver(this);
    widget.remote.inputDropped.removeListener(_onInputDropped);
    widget.remote.historyPrependTick.removeListener(_onHistoryPrepend);
    widget.remote.flowFailures.removeListener(_onFlowFailure);
    _scroll.dispose();
    _controller.dispose();
    _focus.dispose();
    _composerFocus.dispose();
    _composerController.dispose();
    super.dispose();
  }

  Future<bool> _leave() async {
    widget.remote.detach(); // 只摘除，会话在宿主机上继续运行
    return true;
  }

  void _snack(String text) {
    ScaffoldMessenger.of(context)
      ..hideCurrentSnackBar()
      ..showSnackBar(SnackBar(content: Text(text), duration: const Duration(seconds: 3)));
  }

  /// 读取手机剪贴板里的图片，发给宿主机放进剪贴板并对当前会话按 Ctrl+V。
  Future<void> _pasteImage() async {
    try {
      final bytes = await ClipboardImage.read();
      if (!mounted) return;
      if (bytes == null || bytes.isEmpty) {
        _snack(tr('剪贴板里没有图片', 'No image in the clipboard'));
        return;
      }
      if (!widget.remote.pasteImage(bytes)) {
        _snack(tr('连接未就绪，图片没有发送', 'Not connected; the image was not sent'));
        return;
      }
      _snack(tr('图片已发送，等待宿主机粘贴', 'Image sent; waiting for the host to paste it'));
    } catch (e) {
      if (!mounted) return;
      _snack(tr('读取剪贴板图片失败：$e', 'Could not read the clipboard image: $e'));
    }
  }

  bool _uploading = false;

  /// 从相册选图，传到宿主机，把文件路径填进撰写栏，由用户补充文字后发送。
  Future<void> _uploadImage() async {
    if (_uploading) return;
    setState(() => _uploading = true);
    try {
      final bytes = await ClipboardImage.pick();
      if (!mounted || bytes == null || bytes.isEmpty) return;
      _snack(tr('正在上传图片…', 'Uploading image…'));
      final path = await widget.remote.uploadImage(bytes);
      if (!mounted) return;
      _insertPath(path);
      _snack(tr('图片已上传，路径已填入撰写栏', 'Image uploaded; its path is in the composer'));
    } catch (e) {
      if (!mounted) return;
      _snack(tr('图片上传失败：$e', 'Image upload failed: $e'));
    } finally {
      if (mounted) {
        setState(() => _uploading = false);
      } else {
        _uploading = false;
      }
    }
  }

  /// 在光标处插入路径（含空白时加引号），两侧与已有文字隔开。
  void _insertPath(String path) {
    final value = _composerController.value;
    final at = value.selection.isValid ? value.selection : TextSelection.collapsed(offset: value.text.length);
    final before = value.text.substring(0, at.start);
    final quoted = path.contains(RegExp(r'\s')) ? '"$path"' : path;
    final inserted = '${before.isEmpty || before.endsWith(' ') || before.endsWith('\n') ? '' : ' '}$quoted ';
    _composerController.value = TextEditingValue(
      text: value.text.replaceRange(at.start, at.end, inserted),
      selection: TextSelection.collapsed(offset: at.start + inserted.length),
    );
  }

  @override
  Widget build(BuildContext context) {
    final r = widget.remote;
    _exitIfOnTop(); // ModalRoute.of 会在这一页重新成为最上层时触发重建
    return PopScope(
      onPopInvokedWithResult: (didPop, _) {
        if (didPop) _leave();
      },
      child: Scaffold(
        backgroundColor: Colors.black,
        appBar: AppBar(
          title: Row(
            children: [
              CliIcon(widget.tool, size: 22),
              const SizedBox(width: 8),
              Flexible(child: Text(widget.title, overflow: TextOverflow.ellipsis)),
            ],
          ),
          actions: [
            IconButton(
              icon: const Icon(Icons.folder_open_outlined),
              tooltip: tr('项目文件', 'Project files'),
              onPressed: () => _openFiles(),
            ),
            // 软键盘会占掉大半屏幕：默认不自动弹出，只在这里手动唤出 / 收起
            IconButton(
              icon: const Icon(Icons.keyboard),
              tooltip: tr('收起 / 唤出键盘', 'Hide / show keyboard'),
              onPressed: () {
                // 系统返回键收起键盘后焦点可能还在终端上，不能只看 _focus.hasFocus
                if (MediaQuery.viewInsetsOf(context).bottom > 0) {
                  FocusManager.instance.primaryFocus?.unfocus();
                } else {
                  _focus.requestFocus();
                }
              },
            ),
            // 撰写栏：原生文本框写长提示词（多行、输入法、语音听写），整段一次发送
            IconButton(
              icon: Icon(_composerOpen ? Icons.close : Icons.edit_note),
              tooltip: _composerOpen ? tr('收起撰写栏', 'Hide composer') : tr('展开撰写栏', 'Show composer'),
              onPressed: () => setState(() => _composerOpen = !_composerOpen),
            ),
            PopupMenuButton<int>(
              tooltip: tr('终端选项', 'Terminal options'),
              onSelected: (value) {
                if (value == 2) {
                  _openText();
                } else if (value == 0) {
                  _openFiles(switchProject: true);
                } else {
                  _stepFontSize(value.toDouble());
                }
              },
              itemBuilder: (_) => [
                PopupMenuItem(value: 2, child: Text(tr('选择 / 复制文字', 'Select / copy text'))),
                PopupMenuItem(value: -1, enabled: _fontSize > _minFontSize, child: Text(tr('缩小字号（增加列数）', 'Smaller text (more columns)'))),
                PopupMenuItem(value: 1, enabled: _fontSize < _maxFontSize, child: Text(tr('放大字号', 'Larger text'))),
                if (_project != null) PopupMenuItem(value: 0, child: Text(tr('切换文件浏览项目', 'Switch project for files'))),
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
                child: Stack(
                  children: [
                    Listener(
                      onPointerDown: _pointerDown,
                      onPointerMove: (event) {
                        final down = _down;
                        if (down != null && (event.position - down.position).distance > kTouchSlop) _down = null;
                      },
                      onPointerCancel: (_) => _down = null,
                      onPointerUp: _pointerUp,
                      child: NotificationListener<ScrollNotification>(
                        onNotification: _onScrollNotification,
                        child: TerminalView(
                          r.terminal,
                          key: _view,
                          controller: _controller,
                          scrollController: _scroll,
                          focusNode: _focus,
                          deleteDetection: true,
                          textStyle: TerminalStyle(fontSize: _fontSize),
                        ),
                      ),
                    ),
                    Positioned(
                      top: 8,
                      right: 8,
                      child: ListenableBuilder(
                        listenable: _controller,
                        builder: (_, _) => _controller.selection == null
                            ? const SizedBox.shrink()
                            : _SelectionBar(onCopy: _copySelection, onAll: _openText, onCancel: _controller.clearSelection),
                      ),
                    ),
                  ],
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
                        child: Text(tr('会话已结束，退出码 $code', 'Session ended, exit code $code'), style: const TextStyle(color: Colors.white)),
                      ),
              ),
              if (_composerOpen)
                ValueListenableBuilder<int>(
                  valueListenable: widget.remote.hostMinor,
                  builder: (_, _, _) => _Composer(
                    controller: _composerController,
                    focusNode: _composerFocus,
                    onSend: (text) {
                      widget.remote.sendComposer(text);
                      _composerController.clear();
                    },
                    onPasteImage: widget.remote.canPasteImage ? _pasteImage : null,
                    onUploadImage: widget.remote.canUploadOrClone ? _uploadImage : null,
                    uploading: _uploading,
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

/// 长按选中文字后浮在终端上的操作条。
class _SelectionBar extends StatelessWidget {
  const _SelectionBar({required this.onCopy, required this.onAll, required this.onCancel});
  final VoidCallback onCopy;
  final VoidCallback onAll;
  final VoidCallback onCancel;

  @override
  Widget build(BuildContext context) {
    return Material(
      color: AppColors.card,
      elevation: 4,
      borderRadius: BorderRadius.circular(8),
      child: Row(mainAxisSize: MainAxisSize.min, children: [
        TextButton.icon(onPressed: onCopy, icon: const Icon(Icons.copy, size: 18), label: Text(tr('复制', 'Copy'))),
        TextButton(onPressed: onAll, child: Text(tr('全文选择', 'All text'))),
        IconButton(onPressed: onCancel, icon: const Icon(Icons.close, size: 18), tooltip: tr('取消选择', 'Clear selection')),
      ]),
    );
  }
}

class _StateDot extends StatelessWidget {
  const _StateDot(this.state);
  final LinkState state;

  @override
  Widget build(BuildContext context) {
    final (color, label) = switch (state) {
      LinkState.connected => (Colors.greenAccent, tr('已连接', 'Connected')),
      LinkState.reconnecting => (Colors.orangeAccent, tr('重连中', 'Reconnecting')),
      LinkState.connecting => (Colors.orangeAccent, tr('连接中', 'Connecting')),
      _ => (Colors.redAccent, tr('已断开', 'Disconnected')),
    };
    return Tooltip(
      message: label,
      child: Row(mainAxisSize: MainAxisSize.min, children: [
        Icon(Icons.circle, size: 10, color: color),
        if (state != LinkState.connected) ...[
          const SizedBox(width: 6),
          Text(label, style: const TextStyle(fontSize: 12)),
        ],
      ]),
    );
  }
}

/// 撰写栏：原生文本框写长提示词。多行、系统输入法、语音听写都用原生能力；
/// 发送时整段一次写入终端（bracketed paste 包裹），再回车。与 xterm 的逐键输入共存：
/// 点终端任意处回到逐键输入，点撰写栏的发送按钮整段提交。
class _Composer extends StatelessWidget {
  const _Composer({required this.controller, required this.focusNode, required this.onSend, required this.onPasteImage, required this.onUploadImage, this.uploading = false});
  final TextEditingController controller;
  final FocusNode focusNode;
  final void Function(String text) onSend;
  /// 为空表示宿主机版本不支持，不显示按钮
  final VoidCallback? onPasteImage;
  final VoidCallback? onUploadImage;
  final bool uploading;

  @override
  Widget build(BuildContext context) {
    return Container(
      color: AppColors.card,
      padding: const EdgeInsets.fromLTRB(8, 8, 8, 4),
      child: Row(
        crossAxisAlignment: CrossAxisAlignment.end,
        children: [
          Expanded(
            child: TextField(
              controller: controller,
              focusNode: focusNode,
              minLines: 1,
              maxLines: 6,
              style: const TextStyle(fontSize: 14),
              decoration: InputDecoration(
                hintText: tr('写提示词…（多行、输入法、语音听写）', 'Write a prompt… (multi-line, IME, dictation)'),
                border: OutlineInputBorder(),
                contentPadding: EdgeInsets.all(8),
              ),
              textInputAction: TextInputAction.newline,
            ),
          ),
          const SizedBox(width: 4),
          if (onUploadImage != null) Padding(
            padding: const EdgeInsets.only(bottom: 4),
            child: IconButton(
              onPressed: uploading ? null : onUploadImage,
              icon: uploading
                  ? const SizedBox.square(dimension: 18, child: CircularProgressIndicator(strokeWidth: 2))
                  : const Icon(Icons.add_photo_alternate_outlined),
              tooltip: uploading ? tr('正在上传图片…', 'Uploading image…') : tr('从相册上传图片', 'Upload a photo'),
            ),
          ),
          if (onPasteImage != null) Padding(
            padding: const EdgeInsets.only(bottom: 4),
            child: IconButton(
              onPressed: onPasteImage,
              icon: const Icon(Icons.image_outlined),
              tooltip: tr('粘贴图片', 'Paste image'),
            ),
          ),
          const SizedBox(width: 4),
          Padding(
            padding: const EdgeInsets.only(bottom: 4),
            child: FilledButton(
              onPressed: () {
                final text = controller.text;
                if (text.trim().isNotEmpty) onSend(text);
              },
              child: Text(tr('发送', 'Send')),
            ),
          ),
        ],
      ),
    );
  }
}

/// 手机软键盘没有的按键。顺序：Esc、Tab、方向键、/、回车、翻页在前，CLI 工具相关的组合键与字符在后。
class _ShortcutBar extends StatelessWidget {
  const _ShortcutBar({required this.remote});
  final RemoteTerminal remote;

  Widget _btn(String label, VoidCallback onTap, {bool active = false}) => Padding(
        padding: const EdgeInsets.symmetric(horizontal: 3, vertical: 4),
        child: Material(
          color: active ? AppColors.primary : AppColors.chip,
          borderRadius: BorderRadius.circular(6),
          child: InkWell(
            borderRadius: BorderRadius.circular(6),
            onTap: onTap,
            child: Container(
              constraints: const BoxConstraints(minWidth: 44, minHeight: 44),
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
      color: AppColors.card,
      child: SingleChildScrollView(
        scrollDirection: Axis.horizontal,
        child: ValueListenableBuilder<bool>(
          valueListenable: r.ctrlArmed,
          builder: (_, ctrl, _) => Row(children: [
            _btn('Esc', () => r.key(TerminalKey.escape)),
            _btn('Tab', () => r.key(TerminalKey.tab)),
            _btn('↑', () => r.key(TerminalKey.arrowUp)),
            _btn('↓', () => r.key(TerminalKey.arrowDown)),
            _btn('←', () => r.key(TerminalKey.arrowLeft)),
            _btn('→', () => r.key(TerminalKey.arrowRight)),
            _btn('/', () => r.sendText('/')),
            _btn('Enter', () => r.key(TerminalKey.enter)),
            _btn('PgUp', () => r.key(TerminalKey.pageUp)),
            _btn('PgDn', () => r.key(TerminalKey.pageDown)),
            _btn('Ctrl', r.toggleCtrl, active: ctrl),
            const Padding(
              padding: EdgeInsets.symmetric(horizontal: 4),
              child: SizedBox(height: 24, child: VerticalDivider(width: 1, color: Colors.white24)),
            ),
            _btn('^C', () => r.key(TerminalKey.keyC, ctrl: true)),
            _btn('^D', () => r.key(TerminalKey.keyD, ctrl: true)),
            const Padding(
              padding: EdgeInsets.symmetric(horizontal: 4),
              child: SizedBox(height: 24, child: VerticalDivider(width: 1, color: Colors.white24)),
            ),
            _btn('y', () => r.sendText('y')),
            _btn('n', () => r.sendText('n')),
            _btn('-', () => r.sendText('-')),
            _btn('|', () => r.sendText('|')),
            _btn('~', () => r.sendText('~')),
          ]),
        ),
      ),
    );
  }
}
