import 'dart:async';
import 'dart:convert';

import 'package:flutter/foundation.dart';
import 'package:xterm/xterm.dart';

import 'src/rust/api/client.dart';

enum LinkState { idle, connecting, connected, reconnecting, closed }

/// 把异常压成一行可读文字。Rust 侧的 `AnyhowException` 会带上二十多行回溯，
/// 直接展示会铺满整个屏幕，所以只保留第一行并限制长度。
String shortError(Object e) {
  var s = e.toString();
  const prefix = 'AnyhowException(';
  if (s.startsWith(prefix)) s = s.substring(prefix.length);
  s = s.split('\n').first.trim();
  return s.length > 160 ? '${s.substring(0, 160)}…' : s;
}

/// 一个到宿主机的远程终端：把宿主机事件喂给 xterm 的 [Terminal]，把键盘输入与尺寸变化回传，
/// 连接意外断开后自动重连并重新挂接到原会话（宿主机上的进程一直在运行）。
class RemoteTerminal {
  RemoteTerminal({required this.params, int maxScrollback = 2000})
      : terminal = Terminal(maxLines: maxScrollback) {
    terminal.onOutput = (data) {
      var out = data;
      // 粘滞 Ctrl：点一下 Ctrl，再输入的下一个字母变成控制字符（手机键盘没有 Ctrl 键）
      if (ctrlArmed.value) {
        ctrlArmed.value = false;
        if (data.length == 1) {
          final c = data.codeUnitAt(0);
          final up = (c >= 0x61 && c <= 0x7a) ? c - 0x20 : c;
          if (up >= 0x40 && up <= 0x5f) out = String.fromCharCode(up & 0x1f);
        }
      }
      _client?.input(data: utf8.encode(out));
    };
    terminal.onResize = (w, h, pw, ph) {
      _rows = h;
      _cols = w;
      try {
        _client?.resize(rows: h, cols: w);
      } catch (_) {}
    };
  }

  final ConnectParams params;
  final Terminal terminal;

  final ValueNotifier<LinkState> state = ValueNotifier(LinkState.idle);
  final ValueNotifier<List<SessionInfo>> sessions = ValueNotifier(const []);
  final ValueNotifier<List<String>> tools = ValueNotifier(const []);
  /// 第一份会话列表与工具列表是否已经收到。没收到之前，空列表只表示“还没拿到”，界面不能说“没有会话”。
  final ValueNotifier<bool> sessionsLoaded = ValueNotifier(false);
  final ValueNotifier<bool> toolsLoaded = ValueNotifier(false);
  final ValueNotifier<int?> attachedSession = ValueNotifier(null);
  final ValueNotifier<String?> lastError = ValueNotifier(null);
  final ValueNotifier<int?> exitCode = ValueNotifier(null);
  final ValueNotifier<bool> ctrlArmed = ValueNotifier(false);
  final ValueNotifier<List<ProjectInfo>> projects = ValueNotifier(const []);
  /// 正在向宿主机读取项目列表。宿主机要扫描目录，家目录大时要几秒；界面据此显示“读取中”，而不是误报“没有项目”。
  final ValueNotifier<bool> projectsLoading = ValueNotifier(false);
  /// 最近一次读取项目失败的原因；成功后清空。
  final ValueNotifier<String?> projectsError = ValueNotifier(null);
  Timer? _projectsTimer;

  // 目录、文件、git 的应答走这里，由 [_ask] 按条件取走；错误单独成流，让等待中的请求立刻失败而不是超时
  final StreamController<HostEvent> _browse = StreamController<HostEvent>.broadcast();
  final StreamController<String> _errors = StreamController<String>.broadcast();

  RdClient? _client;
  StreamSubscription<HostEvent>? _sub;
  bool _userClosed = false;
  int _rows = 24;
  int _cols = 80;
  int? _wantSession; // 断线重连后要重新挂接的会话
  int? _shownSession; // 终端当前显示的会话
  Duration _backoff = const Duration(seconds: 1);

  /// 解码器按字节流持续解码，避免一个多字节字符被分片截断时出现乱码。
  late ByteConversionSink _utf8 = _newDecoder();
  ByteConversionSink _newDecoder() => const Utf8Decoder(allowMalformed: true).startChunkedConversion(_TermSink(terminal));

  /// 首次连接。失败会抛出，不进入自动重连。
  Future<void> connect() async {
    _userClosed = false;
    state.value = LinkState.connecting;
    await _open();
  }

  Future<void> _open() async {
    final client = await RdClient.connect(params: params);
    _client = client;
    _sub = client.events().listen(_onEvent, onError: (Object e) => _onClosed(shortError(e)), onDone: () {});
    state.value = LinkState.connected;
    _backoff = const Duration(seconds: 1);
    lastError.value = null;
    client.listTools();
    client.listSessions();
    // 重连：回到原会话，宿主机会下发整屏快照
    final want = _wantSession;
    if (want != null) {
      client.attach(session: want, rows: _rows, cols: _cols);
    }
  }

  void _onEvent(HostEvent e) {
    switch (e) {
      case HostEvent_Sessions(:final list):
        sessionsLoaded.value = true;
        sessions.value = list;
      case HostEvent_Tools(:final names):
        toolsLoaded.value = true;
        tools.value = names;
      case HostEvent_Attached(:final session):
        if (_shownSession != session) {
          // 切到另一个会话：清掉上一个会话遗留的屏幕与滚动历史（重连回同一会话则保留）
          terminal.mainBuffer.clear();
          terminal.altBuffer.clear();
          _shownSession = session;
        }
        attachedSession.value = session;
        _wantSession = session;
        exitCode.value = null;
      case HostEvent_Snapshot(:final data):
        _utf8.close();
        _utf8 = _newDecoder(); // 快照是一个全新的起点，丢弃残留的半个字符
        _utf8.add(data);
      case HostEvent_Output(:final data):
        _utf8.add(data);
      case HostEvent_Exited(:final session, :final code):
        if (session == _wantSession) {
          exitCode.value = code ?? -1;
          _wantSession = null;
          attachedSession.value = null;
        }
        _client?.listSessions();
      case HostEvent_Detached():
        attachedSession.value = null;
        _wantSession = null;
      case HostEvent_Projects(:final list):
        _projectsTimer?.cancel();
        projectsLoading.value = false;
        projectsError.value = null;
        projects.value = list;
      case HostEvent_Dir() || HostEvent_File() || HostEvent_Written() || HostEvent_GitStatus() || HostEvent_GitDiff():
        _browse.add(e);
      case HostEvent_Error(:final message):
        _errors.add(message);
        lastError.value = message;
        // 正在读取项目时收到错误，多半就是这次读取失败了
        if (projectsLoading.value) _projectsFailed(message);
        // 重连时会话已不存在：放弃重新挂接，回到列表
        if (message == 'no such session') {
          _wantSession = null;
          attachedSession.value = null;
        }
      case HostEvent_Closed(:final reason):
        _onClosed(reason);
    }
  }

  void _onClosed(String reason) {
    _sub?.cancel();
    _sub = null;
    _client = null;
    if (projectsLoading.value) _projectsFailed('连接已断开');
    // 重连后会重新取一遍列表，这段时间不要拿旧的“空”当结论
    sessionsLoaded.value = false;
    toolsLoaded.value = false;
    if (_userClosed) {
      state.value = LinkState.closed;
      return;
    }
    // 先改状态再写错误：监听者据此判断"重连中"时不再弹提示
    state.value = LinkState.reconnecting;
    lastError.value = reason;
    _scheduleReconnect();
  }

  void _scheduleReconnect() {
    final delay = _backoff;
    _backoff = Duration(seconds: (_backoff.inSeconds * 2).clamp(1, 30));
    Timer(delay, () async {
      if (_userClosed) return;
      try {
        await _open();
      } catch (e) {
        lastError.value = shortError(e);
        if (!_userClosed) _scheduleReconnect();
      }
    });
  }

  // ---- 对 UI 暴露的操作 ----

  void newSession(String tool, {String? cwd}) {
    _client?.newSession(tool: tool, cwd: cwd, rows: _rows, cols: _cols);
  }

  void attach(int session) {
    _wantSession = session;
    _client?.attach(session: session, rows: _rows, cols: _cols);
  }

  void detach() {
    _wantSession = null;
    _client?.detach();
  }

  void refreshSessions() => _client?.listSessions();

  void kill(int session) => _client?.kill(session: session);

  // ---- 项目与文件 ----

  void refreshProjects() {
    final c = _client;
    if (c == null) {
      projectsError.value = '还没有连上宿主机';
      return;
    }
    projectsLoading.value = true;
    projectsError.value = null;
    _projectsTimer?.cancel();
    // 兜底：宿主机一直不应答时不能让转圈永远转下去
    _projectsTimer = Timer(const Duration(seconds: 60), () {
      if (projectsLoading.value) _projectsFailed('宿主机 60 秒内没有应答');
    });
    c.listProjects();
  }

  void _projectsFailed(String message) {
    _projectsTimer?.cancel();
    projectsLoading.value = false;
    projectsError.value = message;
  }

  /// 发出请求并等待匹配的应答；宿主机返回错误或 15 秒无应答则抛出。
  Future<T> _ask<T extends HostEvent>(void Function(RdClient c) send, bool Function(T) match) async {
    final c = _client;
    if (c == null) throw StateError('未连接');
    final done = Completer<T>();
    final subs = <StreamSubscription<Object?>>[
      _browse.stream.listen((e) {
        if (e is T && match(e) && !done.isCompleted) done.complete(e);
      }),
      _errors.stream.listen((m) {
        if (!done.isCompleted) done.completeError(m);
      }),
    ];
    try {
      send(c);
      return await done.future.timeout(const Duration(seconds: 15), onTimeout: () => throw '宿主机没有应答');
    } finally {
      for (final s in subs) {
        s.cancel();
      }
    }
  }

  Future<List<DirEntry>> listDir(String project, String path) async =>
      (await _ask<HostEvent_Dir>((c) => c.listDir(project: project, path: path), (e) => e.project == project && e.path == path)).entries;

  Future<HostEvent_File> readFile(String project, String path) =>
      _ask<HostEvent_File>((c) => c.readFile(project: project, path: path), (e) => e.project == project && e.path == path);

  /// 覆盖保存已存在的 Markdown 文件。[baseRev] 是读取时拿到的版本号；宿主机上的文件之后被改过，
  /// 会抛出以 `conflict` 开头的错误。
  Future<HostEvent_Written> writeFile(String project, String path, List<int> data, String baseRev) =>
      _ask<HostEvent_Written>((c) => c.writeFile(project: project, path: path, data: Uint8List.fromList(data), baseRev: baseRev), (e) => e.project == project && e.path == path);

  Future<String> gitStatus(String project) async =>
      (await _ask<HostEvent_GitStatus>((c) => c.gitStatus(project: project), (e) => e.project == project)).text;

  Future<HostEvent_GitDiff> gitDiff(String project, {String? path}) =>
      _ask<HostEvent_GitDiff>((c) => c.gitDiff(project: project, path: path), (e) => e.project == project && e.path == path);

  void newSessionInProject(String tool, String project) {
    _client?.newSessionInProject(tool: tool, project: project, rows: _rows, cols: _cols);
  }

  /// 发送原始字节（快捷键栏用）。
  void sendBytes(List<int> data) => _client?.input(data: data);

  void sendText(String s) => sendBytes(utf8.encode(s));

  /// 发送特殊键，由 xterm 按当前终端模式（如应用光标模式）编码。
  void key(TerminalKey k, {bool ctrl = false}) => terminal.keyInput(k, ctrl: ctrl);

  void toggleCtrl() => ctrlArmed.value = !ctrlArmed.value;

  /// 主动关闭：会话在宿主机上继续运行，不会自动重连。
  void close() {
    _userClosed = true;
    _client?.close();
    _sub?.cancel();
    _client = null;
    state.value = LinkState.closed;
  }
}

class _TermSink implements Sink<String> {
  _TermSink(this.terminal);
  final Terminal terminal;
  @override
  void add(String data) => terminal.write(data);
  @override
  void close() {}
}
