import 'dart:async';
import 'dart:convert';
import 'dart:typed_data';

import 'package:flutter/foundation.dart';
import 'package:flutter/widgets.dart' show AppLifecycleState, WidgetsBinding;
import 'package:xterm/xterm.dart';

import 'keep_alive.dart';
import 'notify.dart';
import 'session_flow.dart';
import 'src/rust/api/client.dart';
import 'i18n.dart';
import 'wheel_mouse.dart';

enum LinkState { idle, connecting, connected, reconnecting, closed }

/// 把异常压成一行可读文字。Rust 侧的 `AnyhowException` 会带上二十多行回溯，
/// 直接展示会铺满整个屏幕，所以只保留第一行并限制长度。
String shortError(Object e) {
  var s = e.toString();
  const prefix = 'AnyhowException(';
  if (s.startsWith(prefix)) s = s.substring(prefix.length);
  s = s.split('\n').first.trim();
  // 版本不符的提示保持明文中文（旧版本认不出消息码），在这里按界面语言改写
  if (!isZh) {
    s = s.replaceFirstMapped(
      RegExp(r'协议版本不一致（宿主机 ([\d.]+)，客户端 ([\d.]+)），请把两端升级到同一大?版本'),
      (m) => 'Protocol version mismatch (host ${m[1]}, this app ${m[2]}); upgrade both to the same major version',
    );
  }
  return s.length > 160 ? '${s.substring(0, 160)}…' : s;
}

/// 手机端贴图输入的前缀：后面直接跟图片文件字节。宿主机识别后把图片放进宿主机剪贴板，
/// 再向会话发送 Ctrl+V，让 AI CLI 自己的粘贴图片功能接收。与 rd-core 的 `PASTE_IMAGE_PREFIX` 一致。
const pasteImagePrefix = '\x1b]5522;rd-paste-image\x07';

/// 一个到宿主机的远程终端：把宿主机事件喂给 xterm 的 [Terminal]，把键盘输入与尺寸变化回传，
/// 连接意外断开后自动重连并重新挂接到原会话（宿主机上的进程一直在运行）。
class RemoteTerminal {
  RemoteTerminal({
    required this.params,
    int maxScrollback = 6000,
    this.keepInBackground = true,
    /// 建立到宿主机的连接。默认走 Rust 桥；测试注入假连接，不需要原生库和网络。
    @visibleForTesting Future<RdClient> Function(ConnectParams)? connector,
  })  : terminal = Terminal(maxLines: maxScrollback, mouseHandler: const WheelMouseHandler()),
        _connector = connector ?? ((p) => RdClient.connect(params: p)) {
    terminal.onOutput = (data) {
      // 回放历史、快照时终端模型对里面查询序列的自动应答：不是用户输入，查询也早已过时，静默丢弃
      if (_replaying) return;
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
      // 断线重连期间、或还没重新挂接到会话时，输入没有可信的去处：丢弃并提示，绝不缓存后补发
      // （补发会把残缺的命令送进重新挂接上的会话）
      _sendInput(utf8.encode(out));
    };
    terminal.onResize = (w, h, pw, ph) {
      _rows = h;
      _cols = w;
      // 带上界面显示的会话号：宿主机已经切到别的会话时，这次改尺寸会被丢弃，不会改到别人的终端
      final shown = _flow.shown;
      if (shown == null || !_flow.live) return;
      try {
        _client?.resize(session: shown, rows: h, cols: w);
      } catch (_) {}
    };
  }

  /// 弹“会话在等你”通知；测试里换成记录调用的假实现。
  @visibleForTesting
  Future<void> Function({required String tool}) notifyWaiting = Notifier.instance.sessionWaiting;

  /// 连着期间保持进程存活的前台服务；测试里换成记录调用的实例。
  @visibleForTesting
  KeepAlive keepAlive = KeepAlive.instance;

  /// App 是否在前台；测试里可换。
  @visibleForTesting
  bool Function() isForeground = () => WidgetsBinding.instance.lifecycleState == AppLifecycleState.resumed;

  final ConnectParams params;
  /// 只在前台看一眼的连接（用量屏保）不启动保活服务
  final bool keepInBackground;
  final Terminal terminal;
  final Future<RdClient> Function(ConnectParams) _connector;

  final ValueNotifier<LinkState> state = ValueNotifier(LinkState.idle);
  /// 握手协商出的协议小版本号。旧宿主机不认识的功能，界面要藏起来，请求也不能发。
  final ValueNotifier<int> hostMinor = ValueNotifier(0);
  /// 10.1 起支持贴图；发给 10.0 的宿主机会被当成键盘输入敲进终端
  bool get canPasteImage => hostMinor.value >= 1;
  /// 10.2 起支持图片上传与仓库克隆
  bool get canUploadOrClone => hostMinor.value >= 2;
  /// 10.3 起挂接只补发最近的滚动历史窗口，更早的历史向上翻页时再拉取
  bool get canPageHistory => hostMinor.value >= 3;
  /// 10.5 起宿主机能回答订阅用量
  bool get canShowUsage => hostMinor.value >= 5;
  final ValueNotifier<List<ToolUsage>> usage = ValueNotifier(const []);

  /// 正在等待宿主机返回更早的一页历史
  final ValueNotifier<bool> historyLoading = ValueNotifier(false);
  /// 当前已加载的历史之前还有更早的历史可拉
  final ValueNotifier<bool> hasOlderHistory = ValueNotifier(false);
  /// 每次成功把更早的一页并入终端后加一；终端页据此保持滚动位置不乱跳
  final ValueNotifier<int> historyPrependTick = ValueNotifier(0);

  /// 一次翻页最多请求的字节数（宿主机按上限封顶）
  static const int historyPageBytes = 64 * 1024;

  /// 已加载的滚动历史块，按从早到晚排列。挂接时先收到最近窗口，翻页得到的更早页插到最前面。
  final List<Uint8List> _historyBlocks = [];
  /// 已加载历史里最早一页的绝对偏移（字节），用于下一次翻页；null 表示还没有历史窗口信息
  int? _historyOldest;
  bool _historyHasMore = false;
  final ValueNotifier<List<SessionInfo>> sessions = ValueNotifier(const []);
  final ValueNotifier<List<String>> tools = ValueNotifier(const []);
  /// 第一份会话列表与工具列表是否已经收到。没收到之前，空列表只表示“还没拿到”，界面不能说“没有会话”。
  final ValueNotifier<bool> sessionsLoaded = ValueNotifier(false);
  final ValueNotifier<bool> toolsLoaded = ValueNotifier(false);
  final ValueNotifier<int?> attachedSession = ValueNotifier(null);
  /// 正在等用户确认（收到“会话在等你”）的会话号；用户进入会话后清掉。
  /// 外部终端里的进程没有会话号，只弹系统通知，不进这张表。
  final ValueNotifier<Set<int>> waitingSessions = ValueNotifier(const <int>{});
  final ValueNotifier<String?> lastError = ValueNotifier(null);
  final ValueNotifier<int?> exitCode = ValueNotifier(null);
  final ValueNotifier<bool> ctrlArmed = ValueNotifier(false);
  /// 因为没有挂接上会话而被丢弃的输入次数；终端页据此提示“这次输入没有发送”。
  final ValueNotifier<int> inputDropped = ValueNotifier(0);
  final ValueNotifier<List<ProjectInfo>> projects = ValueNotifier(const []);
  /// 正在向宿主机读取项目列表。宿主机要扫描目录，家目录大时要几秒；界面据此显示“读取中”，而不是误报“没有项目”。
  final ValueNotifier<bool> projectsLoading = ValueNotifier(false);
  /// 最近一次读取项目失败的原因；成功后清空。
  final ValueNotifier<String?> projectsError = ValueNotifier(null);
  Timer? _projectsTimer;

  /// 本机其他终端里正在运行、可以接管的 AI CLI（claude / codex / codebuddy / agy）。
  final ValueNotifier<List<ExternalInfo>> externals = ValueNotifier(const []);
  /// 第一份 external 列表是否已收到。没收到之前，空只表示“还没拿到”。
  final ValueNotifier<bool> externalsLoaded = ValueNotifier(false);

  // 目录、文件、git 的应答走这里，由 [_ask] 按条件取走；错误单独成流，让等待中的请求立刻失败而不是超时
  final StreamController<HostEvent> _browse = StreamController<HostEvent>.broadcast();
  final StreamController<String> _errors = StreamController<String>.broadcast();

  RdClient? _client;
  StreamSubscription<HostEvent>? _sub;
  bool _userClosed = false;
  int _rows = 24;
  int _cols = 80;
  /// 挂接哪个会话、输入何时可以放开：见 [SessionFlow]
  late final SessionFlow _flow = SessionFlow(reattach: (s) => FlowOp.attach(s, send: () => _sendAttach(s)));
  Timer? _flowTimer;
  /// 换会话失败的次数与最近一次原因；终端页据此提示并回到列表
  final ValueNotifier<int> flowFailures = ValueNotifier(0);
  Duration _backoff = const Duration(seconds: 1);

  /// 解码器按字节流持续解码，避免一个多字节字符被分片截断时出现乱码。
  late ByteConversionSink _utf8 = _newDecoder();
  ByteConversionSink _newDecoder() => const Utf8Decoder(allowMalformed: true).startChunkedConversion(_TermSink(terminal));

  /// 正在把宿主机回放的内容（滚动历史、整屏快照）写进终端模型。写入是同步的，自动应答在写入期间产生。
  bool _replaying = false;

  void _feed(List<int> data, {required bool replay}) {
    _replaying = replay;
    try {
      _utf8.add(data);
    } finally {
      _replaying = false;
    }
  }

  /// 挂接新会话（或断开）时清掉历史分页状态，等宿主机下发新的最近窗口。
  void _resetHistory() {
    _historyBlocks.clear();
    _historyOldest = null;
    _historyHasMore = false;
    historyLoading.value = false;
    hasOlderHistory.value = false;
  }

  /// 向上翻页：拉取当前已加载历史之前的一页。
  /// 返回 false 表示没有发出请求（宿主机不支持、没有更早历史、正在加载或当前没有挂接会话）。
  bool loadOlderHistory() {
    if (!canPageHistory || !_flow.live || !_historyHasMore) return false;
    if (historyLoading.value) return false;
    final client = _client;
    final shown = _flow.shown;
    final oldest = _historyOldest;
    if (client == null || shown == null || oldest == null) return false;
    historyLoading.value = true;
    try {
      client.loadHistory(
        session: shown,
        before: BigInt.from(oldest),
        maxBytes: historyPageBytes,
      );
    } catch (_) {
      historyLoading.value = false;
      return false;
    }
    return true;
  }

  /// 翻页成功后重建终端：先按从早到晚重放已加载的历史块，再用宿主机随页附带的新快照还原当前屏。
  /// 这与挂接时“先历史、后快照”的顺序一致，实时输出在宿主机发送快照之后的才继续叠加。
  void _rebuildTerminalWithHistory(Uint8List snapshot) {
    terminal.mainBuffer.clear();
    terminal.mainBuffer.setCursor(0, 0);
    terminal.altBuffer.clear();
    terminal.altBuffer.setCursor(0, 0);
    _utf8.close();
    _utf8 = _newDecoder();
    for (final block in _historyBlocks) {
      _feed(block, replay: true);
    }
    _feed(snapshot, replay: true);
  }

  /// 首次连接。失败会抛出，不进入自动重连。
  Future<void> connect() async {
    _userClosed = false;
    state.value = LinkState.connecting;
    await _open();
  }

  /// 连接代次：每建立一条新连接、每断开一次都加一。事件回调带着自己所属的代次，
  /// 过期的（旧连接上迟到的回执、迟到的 Closed）一律忽略，碰不到当前连接的状态。
  int _gen = 0;
  Timer? _reconnectTimer;
  bool _opening = false;

  Future<void> _open() async {
    final client = await _connector(params);
    if (_userClosed) {
      // 等建连的时候用户已经退出了：这条迟到的连接不能复活，也不留订阅和定时器
      try {
        client.close();
      } catch (_) {}
      return;
    }
    final gen = ++_gen;
    StreamSubscription<HostEvent>? sub;
    try {
      sub = client.events().listen(
            (e) {
              if (gen == _gen) _onEvent(e);
            },
            onError: (Object e) {
              if (gen == _gen) _onClosed(shortError(e));
            },
            onDone: () {},
          );
      hostMinor.value = client.protocolMinor();
      client.listTools();
      client.listSessions();
      if (canShowUsage) {
        client.listUsage();
      } else {
        usage.value = const [];
      }
    } catch (_) {
      // 初始化失败：这条连接没有发布出去，清理干净后交给重连调度（只有那里一处会重试）
      _gen++;
      await sub?.cancel();
      try {
        client.close();
      } catch (_) {}
      rethrow;
    }
    _client = client;
    _sub = sub;
    state.value = LinkState.connected;
    // 断线重连期间也保持登记，只有 close() 才放手
    if (keepInBackground) unawaited(keepAlive.acquire(this));
    _backoff = const Duration(seconds: 1);
    lastError.value = null;
    // 重连：回到原会话，宿主机会下发整屏快照；用户在断线期间排下的请求接着做
    _flow.onReconnected();
    _publishFlow();
    _flowTimer ??= Timer.periodic(const Duration(seconds: 5), (_) {
      // 在途的换会话请求超时：这条连接上之后的回执不能再信，断开重连，旧连接上迟到的回执随之消失
      if (_flow.checkTimeout()) {
        _publishFlow();
        _dropConnection(tr('宿主机没有应答，重新连接', 'The host did not respond; reconnecting'));
      }
    });
  }

  bool _sendAttach(int session) {
    final c = _client;
    if (c == null) return false;
    c.attach(session: session, rows: _rows, cols: _cols);
    return true;
  }

  /// 主动断开当前连接并走重连流程。
  void _dropConnection(String reason) {
    final c = _client;
    if (c == null) return;
    try {
      c.close();
    } catch (_) {}
    _onClosed(reason);
  }

  int _publishedFailures = 0;
  String _ctrlKey = '';

  /// 把状态机的结果同步给界面：当前挂着的会话、切换失败。
  void _publishFlow() {
    // 粘滞 Ctrl 只属于点亮它的那个会话：换了会话、退出会话或连接断开都要清掉，
    // 否则 A 里点亮的 Ctrl 会把 B 里的第一个字母变成控制字符
    final ctrlKey = '${_flow.want}/${_flow.shown}/${_flow.live}';
    if (ctrlKey != _ctrlKey) {
      _ctrlKey = ctrlKey;
      ctrlArmed.value = false;
    }
    if (attachedSession.value != _flow.want) attachedSession.value = _flow.want;
    if (_flow.failures.length != _publishedFailures) {
      _publishedFailures = _flow.failures.length;
      flowFailures.value++;
    }
  }

  /// 最近一次“进入会话”（挂接/新建）请求的编号。终端页创建时记下它，之后只认领自己这一次的失败。
  int get lastEnterId => _flow.lastEnterId;

  void _markWaiting(int session, bool waiting) {
    final cur = waitingSessions.value;
    if (waiting ? cur.contains(session) : !cur.contains(session)) return;
    final next = {...cur};
    if (waiting) {
      next.add(session);
    } else {
      next.remove(session);
    }
    waitingSessions.value = next;
  }

  /// 用户回到前台、正看着当前显示的会话：它的提醒已经送达，清掉。
  void markShownSeen() {
    final shown = _flow.shown;
    if (shown != null) _markWaiting(shown, false);
  }

  /// 编号为 [id] 的请求失败的原因；没失败为 `null`。
  String? failureFor(int id) => _flow.failures[id];

  void _onEvent(HostEvent e) {
    switch (e) {
      case HostEvent_Sessions(:final list):
        sessionsLoaded.value = true;
        sessions.value = list;
        // 已经结束或从列表里消失的会话不再提醒（宿主机重启、会话被清理）
        final alive = {for (final s in list) if (s.running) s.id};
        final waiting = waitingSessions.value;
        if (waiting.any((id) => !alive.contains(id))) {
          waitingSessions.value = {...waiting.where(alive.contains)};
        }
      case HostEvent_Tools(:final names):
        toolsLoaded.value = true;
        tools.value = names;
      case HostEvent_Attached(:final session):
        if (_flow.onAttached(session)) {
          _markWaiting(session, false);
          // 宿主机紧接着会把这个会话的滚动历史整段补发（Snapshot 之前的 Output），所以不管是切到另一个会话
          // 还是重连回同一个会话，都先清掉本地遗留的屏幕与滚动历史：重连回同一会话时若保留，
          // 补发的历史会和本地已有的那份叠在一起，向上翻到的是重复内容。
          // clear() 不归位光标：不归位的话补发内容从最底行写起，上面一整屏空行会卷进滚动历史
          terminal.mainBuffer.clear();
          terminal.mainBuffer.setCursor(0, 0);
          terminal.altBuffer.clear();
          terminal.altBuffer.setCursor(0, 0);
          exitCode.value = null;
          _resetHistory();
        }
        _publishFlow();
      case HostEvent_Snapshot(:final data):
        if (_flow.onSnapshot()) {
          _utf8.close();
          _utf8 = _newDecoder(); // 快照是一个全新的起点，丢弃残留的半个字符
          _feed(data, replay: true);
          hasOlderHistory.value = canPageHistory && _historyHasMore;
          // 挂接期间终端布局可能已经变了（首次布局、键盘、旋转），那时的改尺寸因为没有目标被丢弃；这里按最新尺寸补发一次
          final shown = _flow.shown;
          if (_flow.live && shown != null) {
            try {
              _client?.resize(session: shown, rows: _rows, cols: _cols);
            } catch (_) {}
          }
        }
        _publishFlow();
      case HostEvent_HistoryPage(:final start, :final data, :final hasMore, :final snapshot):
        if (snapshot == null) {
          // 挂接时下发的最近历史窗口（位于 Attached 与 Snapshot 之间）
          if (_flow.live) {
            // 正常不会在已显示会话后收到；保守起见当实时输出处理
            _feed(data, replay: false);
          } else {
            _historyBlocks.add(data);
            _historyOldest = start.toInt();
            _historyHasMore = hasMore;
            _feed(data, replay: true);
          }
        } else {
          // 翻页应答：附带宿主机当时的整屏快照；data 为空表示没有更早的历史了
          historyLoading.value = false;
          if (_flow.live) {
            if (data.isEmpty) {
              _historyHasMore = false;
              hasOlderHistory.value = false;
            } else {
              _historyBlocks.insert(0, data);
              final startInt = start.toInt();
              if (_historyOldest == null || startInt < _historyOldest!) _historyOldest = startInt;
              _historyHasMore = hasMore;
              hasOlderHistory.value = canPageHistory && _historyHasMore;
              _rebuildTerminalWithHistory(snapshot);
              historyPrependTick.value++;
            }
          }
        }
      case HostEvent_Output(:final data):
        // 输入还没放开时到达的输出是旧版宿主机挂接时补发的历史
        _feed(data, replay: !_flow.live);
      case HostEvent_Exited(:final session, :final code):
        _markWaiting(session, false);
        if (session == _flow.want) exitCode.value = code ?? -1;
        _flow.onExited(session);
        _publishFlow();
        _client?.listSessions();
      case HostEvent_Detached():
        _flow.onDetached();
        _resetHistory();
        _publishFlow();
      case HostEvent_Projects(:final list):
        _projectsTimer?.cancel();
        projectsLoading.value = false;
        projectsError.value = null;
        // 项目列表是两段式：先骨架（git 字段为空），后台补齐后再推完整的。
        // 骨架的 git 字段为空不代表“干净”，不能拿它覆盖已经显示出来的分支与改动标记，
        // 否则下拉刷新时它们会闪空。只在新值 git 字段全空而旧值非空时沿用旧值。
        projects.value = _mergeProjects(projects.value, list);
      case HostEvent_Browse() || HostEvent_Dir() || HostEvent_File() || HostEvent_Written() || HostEvent_Bytes() || HostEvent_GitStatus() || HostEvent_GitDiff():
        _browse.add(e);
      case HostEvent_Error(:final message):
        if (historyLoading.value) historyLoading.value = false;
        _errors.add(message);
        // 先置空再赋值：ValueNotifier 对相同的值不再通知，连续两次相同的错误（如输入队列满）第二次就没有提示了
        lastError.value = null;
        lastError.value = message;
        // 正在读取项目时收到错误，多半就是这次读取失败了
        if (projectsLoading.value) _projectsFailed(message);

      case HostEvent_ImageUploaded(:final id):
        _completeRequest(id, e);
      case HostEvent_GithubRepos(:final id):
        _completeRequest(id, e);
      case HostEvent_Cloned(:final id):
        _completeRequest(id, e);
      case HostEvent_SwitchFailed(:final message):
        // 挂接、新建、接管失败（会话不存在、数量达到上限…）：状态机放弃这个请求，对应的终端页提示并回到列表
        _flow.onSwitchFailed(message);
        _publishFlow();
      case HostEvent_Closed(:final reason):
        _onClosed(reason);
      case HostEvent_SessionWaiting(:final session, :final tool):
        // “会话在等你”（推送第 0 步）：弹本地通知，并在会话列表里标出是哪一个。
        // session 是宿主机自己的会话号（外部终端里的进程为 null）。
        // 用户正开着 App、看着的就是这个会话时不打扰他。
        final watching = session != null && session == _flow.shown && isForeground();
        if (!watching) notifyWaiting(tool: tool);
        if (session != null) _markWaiting(session, !watching);
      case HostEvent_Usage(:final list):
        usage.value = list;
      case HostEvent_Externals(:final list):
        externals.value = list;
        externalsLoaded.value = true;
    }
  }

  /// 测试用：模拟“连接断了”的通知从多处同时到来（Closed 事件、初始化失败、超时断开都会走到 [_onClosed]）。
  @visibleForTesting
  void debugConnectionLost(String reason) => _onClosed(reason);

  void _onClosed(String reason) {
    _gen++; // 这条连接此后的一切回调都是过期的
    _flow.onConnectionLost();
    _publishFlow();
    _sub?.cancel();
    _sub = null;
    _client = null;
    historyLoading.value = false;
    _failRequests(tr('连接已断开', 'Disconnected'));
    if (projectsLoading.value) _projectsFailed(tr('连接已断开', 'Disconnected'));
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

  /// 安排一次重连。同一时刻最多一个待执行的重连和一个进行中的建连：
  /// 初始化异常和 Closed 事件可能先后触发两次调度，没有这道限制就会同时建出两条连接。
  void _scheduleReconnect() {
    if (_userClosed || _reconnectTimer != null || _opening) return;
    final delay = _backoff;
    _backoff = Duration(seconds: (_backoff.inSeconds * 2).clamp(1, 30));
    _reconnectTimer = Timer(delay, () async {
      _reconnectTimer = null;
      if (_userClosed || _opening) return;
      _opening = true;
      try {
        await _open();
      } catch (e) {
        lastError.value = shortError(e);
        _opening = false;
        _scheduleReconnect();
        return;
      }
      _opening = false;
      // 建连期间连接又断了（Closed 在 _opening 为真时被 _scheduleReconnect 挡掉）：这里补一次，不会卡在“重连中”
      if (_client == null && !_userClosed) _scheduleReconnect();
    });
  }

  // ---- 对 UI 暴露的操作 ----

  /// 返回 `false` 表示连接已断开，请求没有发出（调用方应提示，不要进入终端页）。
  bool newSession(String tool, {String? cwd}) {
    if (_client == null) return false;
    _flow.request(FlowOp.create(send: () {
      final c = _client;
      if (c == null) return false;
      c.newSession(tool: tool, cwd: cwd, rows: _rows, cols: _cols);
      return true;
    }));
    _publishFlow();
    return true;
  }

  /// 读取本机其他终端里正在运行、可以接管的 AI CLI。
  void listExternal() => _client?.listExternal();

  /// 接管一个本机进程：结束它，再在宿主机的 PTY 里用该工具的 resume 命令继续同一个对话，并自动挂接。
  /// 返回 `false` 表示连接已断开，请求没有发出。`force` 为真时连忙碌的进程也接管。
  bool takeover(ExternalInfo info, {bool force = false}) {
    final sessionId = info.sessionId;
    if (sessionId == null) return false; // 拿不到会话 ID 不能接管
    if (_client == null) return false;
    _flow.request(FlowOp.create(send: () {
      final c = _client;
      if (c == null) return false;
      c.takeover(
        pid: info.pid,
        started: info.started.toInt(),
        force: force,
        rows: _rows,
        cols: _cols,
        tool: info.tool,
        cwd: info.cwd,
        sessionId: sessionId,
      );
      return true;
    }));
    _publishFlow();
    return true;
  }

  void attach(int session) {
    _markWaiting(session, false); // 用户正在进入这个会话
    _flow.request(FlowOp.attach(session, send: () => _sendAttach(session)));
    _publishFlow();
  }

  void detach() {
    _flow.request(FlowOp.detach(send: () {
      final c = _client;
      if (c == null) return false;
      c.detach();
      return true;
    }));
    _publishFlow();
  }

  /// 当前连接已经挂接上会话且屏幕是它的最新快照：此时键盘输入才会发出去。
  bool get inputReady => _flow.live;

  void refreshSessions() => _client?.listSessions();

  /// 问一次订阅用量；旧宿主机不认识这条消息，不发。
  void refreshUsage() {
    if (canShowUsage) _client?.listUsage();
  }

  void kill(int session) => _client?.kill(session: session);

  // ---- 项目与文件 ----

  void refreshProjects() {
    final c = _client;
    if (c == null) {
      projectsError.value = tr('还没有连上宿主机', 'Not connected to the host yet');
      return;
    }
    projectsLoading.value = true;
    projectsError.value = null;
    _projectsTimer?.cancel();
    // 兜底：宿主机一直不应答时不能让转圈永远转下去
    _projectsTimer = Timer(const Duration(seconds: 60), () {
      if (projectsLoading.value) _projectsFailed(tr('宿主机 60 秒内没有应答', 'The host did not respond within 60 seconds'));
    });
    c.listProjects();
  }

  void _projectsFailed(String message) {
    _projectsTimer?.cancel();
    projectsLoading.value = false;
    projectsError.value = message;
  }

  /// 合并两段式的项目列表：新列表里某项目的 git 字段（分支、改动、最近提交）全空，
  /// 而已有列表里同 ID 的项目这些字段非空时，沿用已有值——骨架的“空”不代表“干净”，
  /// 不能拿它把已经显示出来的分支与改动标记抹掉。完整列表到达时 git 字段有值，正常覆盖。
  static List<ProjectInfo> _mergeProjects(List<ProjectInfo> old, List<ProjectInfo> fresh) {
    if (old.isEmpty) return fresh;
    final byId = {for (final p in old) p.id: p};
    return [
      for (final p in fresh)
        if (_isGitEmpty(p) && byId[p.id] != null && !_isGitEmpty(byId[p.id]!))
          ProjectInfo(
            id: p.id,
            name: p.name,
            relPath: p.relPath,
            branch: byId[p.id]!.branch,
            dirty: byId[p.id]!.dirty,
            lastCommit: byId[p.id]!.lastCommit,
            lastCommitTime: byId[p.id]!.lastCommitTime,
          )
        else
          p,
    ];
  }

  /// git 字段是否全空（骨架的样子）。
  static bool _isGitEmpty(ProjectInfo p) =>
      p.branch == null && !p.dirty && p.lastCommit == null && p.lastCommitTime == null;

  /// 带编号、正在等应答的请求（上传、仓库列表、克隆）。按编号认领应答，别的请求的错误与它们无关。
  final Map<int, Completer<HostEvent>> _requests = {};
  int _nextRequest = 0;

  Future<T> _request<T extends HostEvent>(void Function(RdClient c, int id) send, Duration limit) async {
    final c = _client;
    if (c == null) throw tr('未连接', 'Not connected');
    if (!canUploadOrClone) throw tr('宿主机版本过旧，请先升级宿主机', 'The host is too old; upgrade it first');
    final id = ++_nextRequest;
    final done = _requests[id] = Completer<HostEvent>();
    try {
      send(c, id);
      return await done.future.timeout(limit, onTimeout: () => throw tr('宿主机没有应答', 'The host did not respond')) as T;
    } finally {
      _requests.remove(id);
    }
  }

  void _completeRequest(int id, HostEvent reply) {
    final done = _requests.remove(id);
    if (done != null && !done.isCompleted) done.complete(reply); // 没有：已经超时放弃
  }

  void _failRequests(String reason) {
    for (final done in _requests.values) {
      if (!done.isCompleted) done.completeError(reason);
    }
    _requests.clear();
  }

  /// 把图片传到宿主机的临时目录，返回它在宿主机上的路径。失败、断线、超时抛出原因字符串。
  Future<String> uploadImage(Uint8List bytes) async {
    final reply = await _request<HostEvent_ImageUploaded>((c, id) => c.uploadImage(id: id, data: bytes), const Duration(seconds: 60));
    return reply.path ?? (throw reply.error ?? tr('上传失败', 'Upload failed'));
  }

  /// 宿主机上 `gh` 账号能访问的 GitHub 仓库。
  Future<List<GithubRepo>> githubRepos() async {
    final reply = await _request<HostEvent_GithubRepos>((c, id) => c.githubRepos(id: id), const Duration(seconds: 100));
    final error = reply.error;
    if (error != null) throw error;
    return reply.repos;
  }

  /// 把仓库克隆到宿主机的 [parent] 目录下，返回克隆出来的路径。
  Future<String> cloneRepo(String source, String parent) async {
    // 比宿主机自己的 30 分钟上限稍长
    final reply = await _request<HostEvent_Cloned>((c, id) => c.cloneRepo(id: id, source: source, parent: parent), const Duration(minutes: 31));
    return reply.path ?? (throw reply.error ?? tr('克隆失败', 'Clone failed'));
  }

  /// 宿主机上一个目录的子目录；空串是主目录。
  Future<HostEvent_Browse> browseDir(String path) => _ask<HostEvent_Browse>((c) => c.browseDir(path: path), (_) => true);

  /// 键盘、快捷键栏的输入统一从这里发出；没有挂接上会话时丢弃并提示。
  void _sendInput(List<int> bytes) {
    final client = _client;
    final shown = _flow.shown;
    if (client == null || !_flow.live || shown == null) {
      inputDropped.value++;
      return;
    }
    // 目标会话在这里（输入产生的时刻）定下来：宿主机当前挂接的不是它就丢弃这次输入
    client.input(session: shown, data: bytes);
  }

  /// 撰写栏的发送：整段文本一次写入，再回车。
  /// 程序开启了 bracketed paste（`ESC[?2004h`，终端模型会记下）时，用 `ESC[200~` … `ESC[201~` 包起来，
  /// 让它把整段当成一次粘贴，多行不会变成多次回车；没开启时不能发这对序列——程序不认识，
  /// 会把 `^[[200~` 当成输入原样显示出来——此时多行文本按终端习惯用回车（`\r`）分行。
  void sendComposer(String text) {
    if (text.isEmpty) return;
    final body = terminal.bracketedPasteMode
        ? '\x1B[200~$text\x1B[201~'
        : text.replaceAll('\r\n', '\n').replaceAll('\n', '\r');
    _sendInput(utf8.encode('$body\r'));
  }

  /// 把一张图片发给宿主机放进剪贴板，并向当前会话发送 Ctrl+V。
  /// 返回 `false` 表示连接已断开、还没有挂接好或图片为空，没有发送。
  bool pasteImage(List<int> bytes) {
    if (bytes.isEmpty) return false;
    final c = _client;
    final shown = _flow.shown;
    if (c == null || !_flow.live || shown == null) {
      inputDropped.value++;
      return false;
    }
    if (!canPasteImage) return false;
    c.input(session: shown, data: [...utf8.encode(pasteImagePrefix), ...bytes]);
    return true;
  }

  /// 队尾：下一个请求等它结束再发。第一个请求没有前驱，在调用时才创建已完成的 Future（而不是在字段初始化时——
  /// 那时可能处在别的 Zone 里，之后在 fake async 之类的 Zone 里等它就要等到真实事件循环）。
  Future<void>? _askTail;

  /// 发出请求并等待匹配的应答；宿主机返回错误或 15 秒无应答则抛出。
  /// 请求逐个进行：错误应答不带请求编号，同时只有一个在等时才能确定这个错误是谁的。
  ///
  /// [cancelled] 在请求真正**发出之前**再看一眼（排队等前一个请求期间，调用方可能已经放弃）：
  /// 已经取消就不发，抛出 [CancelledRequest]。已经发出的请求撤不回来，由调用方自己判断。
  Future<T> _ask<T extends HostEvent>(void Function(RdClient c) send, bool Function(T) match, {bool Function()? cancelled}) async {
    final prev = _askTail ?? Future<void>.value();
    final gate = Completer<void>();
    _askTail = gate.future;
    try {
      await prev;
      if (cancelled?.call() ?? false) throw const CancelledRequest();
      return await _askNow<T>(send, match);
    } finally {
      gate.complete();
    }
  }

  Future<T> _askNow<T extends HostEvent>(void Function(RdClient c) send, bool Function(T) match) async {
    final c = _client;
    if (c == null) throw StateError(tr('未连接', 'Not connected'));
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
      return await done.future.timeout(const Duration(seconds: 15), onTimeout: () => throw tr('宿主机没有应答', 'The host did not respond'));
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

  /// 分块读出整个文件的原始字节（PDF 预览用）。单个文件的上限由宿主机限制。
  ///
  /// [cancelled]：页面已经退出就不再要下一块。
  Future<Uint8List> readBytes(String project, String path, {void Function(int got, int total)? onProgress, bool Function()? cancelled}) async {
    final changed = tr('文件在读取时被改动，请重试', 'The file changed while being read; try again');
    final out = BytesBuilder(copy: false);
    int? total;
    do {
      final offset = BigInt.from(out.length);
      final chunk = await _ask<HostEvent_Bytes>(
        (c) => c.readBytes(project: project, path: path, offset: offset),
        (e) => e.project == project && e.path == path && e.offset == offset,
        cancelled: cancelled,
      );
      final size = chunk.total.toInt();
      if (total != null && size != total) throw changed;
      total = size;
      // 没读够却拿到空块：文件变短了。不拦下来会一直原地请求
      if (chunk.data.isEmpty && out.length < size) throw changed;
      out.add(chunk.data);
      onProgress?.call(out.length, size);
    } while (out.length < total);
    return out.takeBytes();
  }

  /// 覆盖保存已存在的 Markdown 文件。[baseRev] 是读取时拿到的版本号；宿主机上的文件之后被改过，
  /// 会抛出以 `conflict` 开头的错误。
  ///
  /// [cancelled]：排队等待期间调用方放弃了（用户确认放弃修改并退出页面）就不发这次写入。
  Future<HostEvent_Written> writeFile(String project, String path, List<int> data, String baseRev, {bool Function()? cancelled}) =>
      _ask<HostEvent_Written>((c) => c.writeFile(project: project, path: path, data: Uint8List.fromList(data), baseRev: baseRev), (e) => e.project == project && e.path == path, cancelled: cancelled);

  Future<String> gitStatus(String project) async =>
      (await _ask<HostEvent_GitStatus>((c) => c.gitStatus(project: project), (e) => e.project == project)).text;

  Future<HostEvent_GitDiff> gitDiff(String project, {String? path}) =>
      _ask<HostEvent_GitDiff>((c) => c.gitDiff(project: project, path: path), (e) => e.project == project && e.path == path);

  /// 返回 `false` 表示连接已断开，请求没有发出。
  bool newSessionInProject(String tool, String project) {
    if (_client == null) return false;
    _flow.request(FlowOp.create(send: () {
      final c = _client;
      if (c == null) return false;
      c.newSessionInProject(tool: tool, project: project, rows: _rows, cols: _cols);
      return true;
    }));
    _publishFlow();
    return true;
  }

  /// 发送原始字节（快捷键栏用）。
  void sendBytes(List<int> data) => _sendInput(data);

  void sendText(String s) => sendBytes(utf8.encode(s));

  /// 发送特殊键，由 xterm 按当前终端模式（如应用光标模式）编码。
  void key(TerminalKey k, {bool ctrl = false}) => terminal.keyInput(k, ctrl: ctrl);

  void toggleCtrl() => ctrlArmed.value = !ctrlArmed.value;

  /// 主动关闭：会话在宿主机上继续运行，不会自动重连。
  void close() {
    _userClosed = true;
    _gen++;
    _reconnectTimer?.cancel();
    _reconnectTimer = null;
    _flowTimer?.cancel();
    _flowTimer = null;
    _client?.close();
    _sub?.cancel();
    _client = null;
    _failRequests(tr('连接已断开', 'Disconnected'));
    unawaited(keepAlive.release(this));
    state.value = LinkState.closed;
  }
}

/// 请求在发出之前被调用方取消了（见 [RemoteTerminal.writeFile]）。
class CancelledRequest {
  const CancelledRequest();
  @override
  String toString() => tr('请求已取消', 'Request cancelled');
}

class _TermSink implements Sink<String> {
  _TermSink(this.terminal);
  final Terminal terminal;
  @override
  void add(String data) => terminal.write(data);
  @override
  void close() {}
}
