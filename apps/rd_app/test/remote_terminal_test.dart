// RemoteTerminal 的连接生命周期、会话切换与输入绑定：用假连接驱动真实的状态机，不需要原生库和网络。
import 'dart:async';
import 'dart:convert';

import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:rd_app/keep_alive.dart';
import 'package:rd_app/remote_terminal.dart';
import 'package:rd_app/src/rust/api/client.dart';

/// 假的宿主机连接：记录发出的请求，宿主机事件由测试经 [emit] 灌进去。
class FakeClient implements RdClient {
  final events$ = StreamController<HostEvent>();
  final calls = <String>[];
  final inputs = <(int, List<int>)>[];
  final resizes = <(int, int, int)>[];
  final uploads = <(int, List<int>)>[];
  bool closed = false;
  bool failOnListTools = false;
  int minor = 2;
  final clones = <(int, String, String)>[];
  final loads = <(int, BigInt, int)>[];

  void emit(HostEvent e) => events$.add(e);

  @override
  Stream<HostEvent> events() => events$.stream;
  @override
  void listTools() {
    if (failOnListTools) throw StateError('boom');
    calls.add('listTools');
  }

  @override
  void listSessions() => calls.add('listSessions');
  @override
  void listExternal() => calls.add('listExternal');
  @override
  void listUsage() => calls.add('listUsage');
  @override
  void takeover({
    required int pid,
    required PlatformInt64 started,
    required bool force,
    required int rows,
    required int cols,
    required String tool,
    required String cwd,
    required String sessionId,
  }) =>
      calls.add('takeover:$tool:$pid');
  @override
  void attach({required int session, required int rows, required int cols}) => calls.add('attach:$session');
  @override
  void loadHistory({required int session, required BigInt before, required int maxBytes}) => loads.add((session, before, maxBytes));
  @override
  void newSession({required String tool, String? cwd, required int rows, required int cols}) => calls.add('new:$tool');
  @override
  void newSessionInProject({required String tool, required String project, required int rows, required int cols}) => calls.add('newIn:$project:$tool');
  @override
  void listProjects() => calls.add('listProjects');
  @override
  void detach() => calls.add('detach');
  @override
  void readFile({required String project, required String path}) => calls.add('readFile:$path');
  @override
  void readBytes({required String project, required String path, required BigInt offset}) => calls.add('readBytes:$path:$offset');
  @override
  void writeFile({required String project, required String path, required List<int> data, required String baseRev}) => calls.add('writeFile:$path');
  @override
  void input({required int session, required List<int> data}) => inputs.add((session, data));
  @override
  void uploadImage({required int id, required List<int> data}) => uploads.add((id, data));
  @override
  int protocolMinor() => minor;
  @override
  void githubRepos({required int id}) => calls.add('githubRepos:$id');
  @override
  void cloneRepo({required int id, required String source, required String parent}) => clones.add((id, source, parent));
  @override
  void browseDir({required String path}) => calls.add('browseDir:$path');
  @override
  void resize({required int session, required int rows, required int cols}) => resizes.add((session, rows, cols));
  @override
  void close() {
    closed = true;
    calls.add('close');
  }

  @override
  dynamic noSuchMethod(Invocation invocation) => throw UnimplementedError('${invocation.memberName}');
}

const params = ConnectParams(serverUrl: '', hostPublicHex: '', keyPath: '');

/// 一台“能计数”的假网络：每次建连都造出一个 [FakeClient]，也可以让建连失败或悬挂。
class FakeNet {
  int minor = 2;
  final clients = <FakeClient>[];
  int attempts = 0;
  int failNext = 0;
  Completer<void>? hold; // 非空时建连一直等到它完成

  Future<RdClient> connect(ConnectParams p) async {
    attempts++;
    if (hold != null) await hold!.future;
    if (failNext > 0) {
      failNext--;
      throw StateError('connection refused');
    }
    final c = FakeClient()..minor = minor;
    clients.add(c);
    return c;
  }

  FakeClient get current => clients.last;
}

HostEvent attached(int s) => HostEvent.attached(session: s, rows: 24, cols: 80);
HostEvent snapshot() => HostEvent.snapshot(data: Uint8List.fromList('screen'.codeUnits));

void main() {
  late FakeNet net;
  late RemoteTerminal r;

  setUp(() {
    net = FakeNet();
    r = RemoteTerminal(params: params, connector: net.connect);
  });

  /// 每个用例结束前关掉连接：flutter_test 在用例体结束时就检查有没有残留的定时器。
  void rtest(String name, Future<void> Function(WidgetTester) body) => testWidgets(name, (t) async {
        try {
          await body(t);
        } finally {
          r.close();
        }
        await t.pump();
      });

  /// 连上并挂接到会话 [s]，等到快照到达、输入放开。
  Future<void> connectAndAttach(WidgetTester t, int s) async {
    await r.connect();
    r.attach(s);
    await t.pump();
    net.current.emit(attached(s));
    await t.pump();
    net.current.emit(snapshot());
    await t.pump();
    expect(r.inputReady, isTrue);
  }

  void type(String ch) => r.terminal.onOutput!(ch);

  rtest('键盘输入带着界面上显示的会话号；没挂接上时丢弃并计数', (t) async {
    await r.connect();
    type('x');
    expect(net.current.inputs, isEmpty, reason: '还没挂接，不能发');
    expect(r.inputDropped.value, 1);
    r.attach(7);
    await t.pump();
    type('y');
    expect(net.current.inputs, isEmpty, reason: '挂接了但快照还没到，仍不放开');
    net.current.emit(attached(7));
    await t.pump();
    net.current.emit(snapshot());
    await t.pump();
    type('z');
    expect(net.current.inputs.single.$1, 7);
    expect(net.current.inputs.single.$2, [0x7a]);
    expect(r.inputDropped.value, 2);
  });

  // 终端查询：DA1、DA2、DSR、光标位置。终端模型收到后会自动经 onOutput 应答
  final queries = Uint8List.fromList('\x1B[c\x1B[>c\x1B[5n\x1B[6n'.codeUnits);

  rtest('回放历史和快照里的终端查询：不应答，也不提示输入丢失', (t) async {
    await r.connect();
    r.attach(1);
    await t.pump();
    net.current.emit(attached(1));
    net.current.emit(HostEvent.output(data: queries));
    net.current.emit(HostEvent.snapshot(data: queries));
    await t.pump();
    expect(r.inputReady, isTrue);
    expect(r.inputDropped.value, 0, reason: '自动应答不是用户输入');
    expect(net.current.inputs, isEmpty, reason: '过去的查询不能把应答发进会话');

    // 断线重连回同一会话，历史再补发一遍
    net.current.emit(const HostEvent.closed(reason: 'lock screen'));
    await t.pump(const Duration(seconds: 2));
    net.current.emit(attached(1));
    net.current.emit(HostEvent.output(data: queries));
    net.current.emit(snapshot());
    await t.pump();
    expect(r.inputDropped.value, 0);
    expect(net.current.inputs, isEmpty);
  });

  rtest('挂接好之后的实时查询照常应答；回放不消耗粘滞 Ctrl，也不挡住用户输入的提示', (t) async {
    await connectAndAttach(t, 1);
    net.current.emit(HostEvent.output(data: queries));
    await t.pump();
    expect(net.current.inputs, hasLength(4));
    expect(net.current.inputs.every((i) => i.$1 == 1), isTrue);

    r.toggleCtrl();
    net.current.emit(HostEvent.snapshot(data: queries)); // 慢连接的重同步快照
    await t.pump();
    expect(net.current.inputs, hasLength(4));
    expect(r.ctrlArmed.value, isTrue);

    r.attach(2);
    await t.pump();
    net.current.emit(attached(2));
    net.current.emit(HostEvent.output(data: queries));
    await t.pump();
    type('x'); // 回放期间用户按键：仍然要提示
    expect(r.inputDropped.value, 1);
  });

  rtest('传图：按编号认领应答；别的错误不影响，失败和断线都把原因交给调用方', (t) async {
    await connectAndAttach(t, 1);
    final bytes = Uint8List.fromList([1, 2, 3]);
    String? got;
    Object? failed;
    void upload() {
      got = null;
      failed = null;
      r.uploadImage(bytes).then((p) => got = p, onError: (Object e) => failed = e);
    }

    upload();
    final first = net.current.uploads.single.$1;
    net.current.emit(const HostEvent.error(message: '别的请求的错误'));
    net.current.emit(HostEvent.imageUploaded(id: first + 100, path: '/tmp/other.png'));
    await t.pump();
    expect((got, failed), (null, null));
    net.current.emit(HostEvent.imageUploaded(id: first, path: '/tmp/a.png'));
    await t.pump();
    expect(got, '/tmp/a.png');

    upload();
    net.current.emit(HostEvent.imageUploaded(id: net.current.uploads.last.$1, error: '图片太大'));
    await t.pump();
    expect(failed, '图片太大');

    upload();
    await t.pump(const Duration(seconds: 61));
    expect(failed, '宿主机没有应答');

    upload();
    net.current.emit(const HostEvent.closed(reason: 'lock screen'));
    await t.pump();
    expect(failed, '连接已断开');
  });

  rtest('粘滞 Ctrl：A 会话点亮后退出，B 会话的第一个字母是原样字母（R11-03）', (t) async {
    await connectAndAttach(t, 1);
    r.toggleCtrl();
    expect(r.ctrlArmed.value, isTrue);
    r.detach();
    await t.pump();
    net.current.emit(const HostEvent.detached());
    await t.pump();
    expect(r.ctrlArmed.value, isFalse, reason: '离开会话就清掉');
    r.attach(2);
    await t.pump();
    net.current.emit(attached(2));
    await t.pump();
    net.current.emit(snapshot());
    await t.pump();
    type('d');
    expect(net.current.inputs.last.$1, 2);
    expect(net.current.inputs.last.$2, [0x64], reason: '不能变成 Ctrl+D (0x04)');
  });

  rtest('粘滞 Ctrl：同一会话里点亮后输入的下一个字母变成控制字符，且只管一次', (t) async {
    await connectAndAttach(t, 1);
    r.toggleCtrl();
    type('c');
    expect(net.current.inputs.last.$2, [0x03]);
    expect(r.ctrlArmed.value, isFalse);
    type('c');
    expect(net.current.inputs.last.$2, [0x63]);
    // 再点亮后，会话里的普通输出不会把它清掉
    r.toggleCtrl();
    net.current.emit(HostEvent.output(data: Uint8List.fromList('hello'.codeUnits)));
    await t.pump();
    expect(r.ctrlArmed.value, isTrue);
  });

  rtest('重连回同一会话：宿主机补发的滚动历史不能和本地已有的那份叠在一起', (t) async {
    Uint8List bytes(String s) => Uint8List.fromList(s.codeUnits);
    int count(String text, String needle) => needle.allMatches(text).length;
    await connectAndAttach(t, 1);
    net.current.emit(HostEvent.output(data: bytes('history-line-A\r\nhistory-line-B\r\n')));
    await t.pump();
    expect(count(r.terminal.buffer.getText(), 'history-line-A'), 1);

    // 断线重连回同一个会话：宿主机在 Attached 之后、Snapshot 之前把整段历史再发一遍
    net.current.emit(const HostEvent.closed(reason: 'lock screen'));
    await t.pump(const Duration(seconds: 2));
    net.current.emit(attached(1));
    await t.pump();
    net.current.emit(HostEvent.output(data: bytes('history-line-A\r\nhistory-line-B\r\n')));
    await t.pump();
    net.current.emit(snapshot());
    await t.pump();

    final text = r.terminal.buffer.getText();
    expect(count(text, 'history-line-A'), 1, reason: '补发的历史替换本地旧内容，而不是追加在后面：\n$text');
    expect(count(text, 'history-line-B'), 1);
  });

  rtest('协议 10.3：挂接只收最近历史窗口，翻页才拉更早的历史并重建终端', (t) async {
    Uint8List bytes(String s) => Uint8List.fromList(utf8.encode(s));
    net.minor = 3;
    await r.connect();
    r.attach(1);
    await t.pump();
    net.current.emit(attached(1));
    await t.pump();
    net.current.emit(HostEvent.historyPage(
      start: BigInt.from(100),
      data: bytes('recent-history\r\n'),
      hasMore: true,
    ));
    await t.pump();
    net.current.emit(snapshot());
    await t.pump();
    expect(r.inputReady, isTrue);
    expect(r.hasOlderHistory.value, isTrue);
    expect(r.terminal.buffer.getText(), contains('recent-history'));

    // 拉取更早一页：发出 LoadHistory，携带当前已加载历史的最早绝对偏移
    expect(r.loadOlderHistory(), isTrue);
    expect(net.current.loads, [(1, BigInt.from(100), RemoteTerminal.historyPageBytes)]);
    expect(r.historyLoading.value, isTrue);
    expect(r.loadOlderHistory(), isFalse, reason: '请求还在路上，不重复发');

    // 宿主应答：更早一页 + 当时的新快照；终端按“更早历史 → 已加载历史 → 新快照”重建
    net.current.emit(HostEvent.historyPage(
      start: BigInt.from(0),
      data: bytes('older-history\r\n'),
      hasMore: false,
      snapshot: bytes('screen-with-recent'),
    ));
    await t.pump();
    expect(r.hasOlderHistory.value, isFalse);
    expect(r.historyLoading.value, isFalse);
    final text = r.terminal.buffer.getText();
    expect(text.indexOf('older-history'), lessThan(text.indexOf('recent-history')),
        reason: '更早的历史应排在后一页之前：\n$text');
    expect(text, contains('screen-with-recent'));
    expect(r.historyPrependTick.value, 1);

    // 没有更多历史后不再发请求
    expect(r.loadOlderHistory(), isFalse);
    expect(net.current.loads.length, 1);
  });

  rtest('补发历史从屏幕左上角写起：上方不能卷进一整屏空行', (t) async {
    await connectAndAttach(t, 1);
    // 把光标推到屏幕底部，再重连回同一会话
    net.current.emit(HostEvent.output(data: Uint8List.fromList(('x\r\n' * 100).codeUnits)));
    await t.pump();
    net.current.emit(const HostEvent.closed(reason: 'lock screen'));
    await t.pump(const Duration(seconds: 2));
    net.current.emit(attached(1));
    await t.pump();
    net.current.emit(HostEvent.output(data: Uint8List.fromList('first-line\r\n'.codeUnits)));
    await t.pump();

    expect(r.terminal.buffer.lines[0].toString(), startsWith('first-line'));
  });

  rtest('会话在等你：正在前台看着的那个会话不弹通知，其他情况都弹', (t) async {
    final shown = <String>[];
    r.notifyWaiting = ({required String tool}) async => shown.add(tool);
    var foreground = true;
    r.isForeground = () => foreground;
    await connectAndAttach(t, 1);

    // 前台、正看着会话 1：不打扰，也不算待确认
    net.current.emit(const HostEvent.sessionWaiting(session: 1, tool: 'claude', cwd: '/p'));
    await t.pump();
    expect(shown, isEmpty);
    expect(r.waitingSessions.value, isEmpty);
    // 同一会话但 App 在后台：弹，并记下等待提醒
    foreground = false;
    net.current.emit(const HostEvent.sessionWaiting(session: 1, tool: 'claude', cwd: '/p'));
    await t.pump();
    expect(shown, ['claude']);
    expect(r.waitingSessions.value, {1});
    // 前台但是别的会话、或外部终端里的进程（没有会话号）：弹；只有带会话号的能进列表
    foreground = true;
    net.current.emit(const HostEvent.sessionWaiting(session: 2, tool: 'codex', cwd: '/p'));
    net.current.emit(const HostEvent.sessionWaiting(tool: 'claude', cwd: '/q'));
    await t.pump();
    expect(shown, ['claude', 'codex', 'claude']);
    expect(r.waitingSessions.value, {1, 2});
  });

  rtest('会话在等你：列表按会话号记下等待提醒，进入、结束或消失就清掉', (t) async {
    r.notifyWaiting = ({required String tool}) async {};
    await r.connect();
    net.current.emit(const HostEvent.sessionWaiting(session: 2, tool: 'claude', cwd: '/p'));
    net.current.emit(const HostEvent.sessionWaiting(session: 3, tool: 'codex', cwd: '/q'));
    await t.pump();
    expect(r.waitingSessions.value, {2, 3});

    // 进入会话 2：它的提醒立刻清掉，其他会话保留
    r.attach(2);
    await t.pump();
    expect(r.waitingSessions.value, {3});

    // 会话 3 结束：不用再确认
    net.current.emit(const HostEvent.exited(session: 3, code: 0));
    await t.pump();
    expect(r.waitingSessions.value, isEmpty);

    // 会话从宿主机列表里消失（被清理 / 宿主机重启）也不再保留
    net.current.emit(const HostEvent.sessionWaiting(session: 4, tool: 'claude', cwd: '/p'));
    await t.pump();
    expect(r.waitingSessions.value, {4});
    net.current.emit(const HostEvent.sessions(list: [
      SessionInfo(id: 1, name: 'claude', rows: 24, cols: 80, running: true, attached: 0, cwd: '/p'),
    ]));
    await t.pump();
    expect(r.waitingSessions.value, isEmpty);
  });

  rtest('粘贴图片：带保留前缀发到当前会话；未挂接时丢弃', (t) async {
    expect(r.pasteImage([1, 2, 3]), isFalse);
    expect(r.inputDropped.value, 1);
    await connectAndAttach(t, 1);
    expect(r.pasteImage(const []), isFalse, reason: '空图片不发');
    expect(r.pasteImage([1, 2, 3]), isTrue);
    final sent = net.current.inputs.single;
    expect(sent.$1, 1);
    expect(sent.$2, [...utf8.encode(pasteImagePrefix), 1, 2, 3]);
  });

  rtest('粘滞 Ctrl：断线、会话退出都会清掉', (t) async {
    await connectAndAttach(t, 1);
    r.toggleCtrl();
    net.current.emit(const HostEvent.closed(reason: 'gone'));
    await t.pump();
    expect(r.ctrlArmed.value, isFalse, reason: '断线清掉');
    await t.pump(const Duration(seconds: 2)); // 重连
    r.toggleCtrl();
    net.current.emit(const HostEvent.exited(session: 1, code: 0));
    await t.pump();
    // 重连成功后 want 仍是 1，退出后不再 live
    expect(r.inputReady, isFalse);
    expect(r.ctrlArmed.value, isFalse, reason: '会话退出清掉');
  });

  rtest('断线后恰好重连一次；重复的 Closed 不会同时建出两条连接', (t) async {
    await r.connect();
    expect(net.attempts, 1);
    final old = net.current;
    old.emit(const HostEvent.closed(reason: 'a'));
    old.emit(const HostEvent.closed(reason: 'b')); // 同一条连接上的重复事件
    await t.pump();
    expect(r.state.value, LinkState.reconnecting);
    await t.pump(const Duration(milliseconds: 500));
    expect(net.attempts, 1, reason: '退避期间不建连');
    await t.pump(const Duration(seconds: 1));
    expect(net.attempts, 2, reason: '只重连一次');
    expect(r.state.value, LinkState.connected);
    // 旧连接此后的事件一律忽略
    old.emit(const HostEvent.closed(reason: 'late'));
    await t.pump();
    expect(r.state.value, LinkState.connected, reason: '旧连接迟到的 Closed 不能把新连接拖垮');
    await t.pump(const Duration(seconds: 5));
    expect(net.attempts, 2);
  });

  rtest('断线通知从多处同时到来：只排一次重连，建连进行中不再起第二个（R8-01）', (t) async {
    await r.connect();
    expect(net.attempts, 1);
    // 同一时刻 3 处都认为连接断了
    r.debugConnectionLost('a');
    r.debugConnectionLost('b');
    r.debugConnectionLost('c');
    await t.pump(const Duration(milliseconds: 1100));
    expect(net.attempts, 2, reason: '三次通知只触发一次重连');
    // 建连很慢（悬挂）期间，又来断线通知：不能再起第二条连接
    net.hold = Completer<void>();
    r.debugConnectionLost('d'); // 此时 _client 是新连接
    await t.pump(const Duration(seconds: 1100 ~/ 1000 + 1));
    expect(net.attempts, 3, reason: '退避到期后开始一次建连');
    r.debugConnectionLost('e');
    r.debugConnectionLost('f');
    await t.pump(const Duration(seconds: 30));
    expect(net.attempts, 3, reason: '上一次建连还没完成，不能叠第二次');
    net.hold!.complete();
    await t.pump();
    await t.pump(const Duration(seconds: 30));
    expect(r.state.value, LinkState.connected);
    expect(net.clients.length, net.attempts, reason: '每次建连成功恰好留下一条连接');
    // 真正要保证的是“只有一条有效订阅”：被丢弃的旧连接的事件流都已经取消订阅
    expect(net.clients.where((c) => c.events$.hasListener).length, 1, reason: '同一时刻只有一条连接还在被监听');
  });

  rtest('重连失败按退避继续，成功后不再重试', (t) async {
    await r.connect();
    net.failNext = 2;
    net.current.emit(const HostEvent.closed(reason: 'x'));
    await t.pump();
    await t.pump(const Duration(seconds: 1)); // 第 1 次重连：失败
    expect(net.attempts, 2);
    await t.pump(const Duration(seconds: 2)); // 退避翻倍：第 2 次：失败
    expect(net.attempts, 3);
    expect(r.state.value, LinkState.reconnecting);
    await t.pump(const Duration(seconds: 4)); // 第 3 次：成功
    expect(net.attempts, 4);
    expect(r.state.value, LinkState.connected);
    await t.pump(const Duration(seconds: 60));
    expect(net.attempts, 4, reason: '连上之后不再有多余的重连');
  });

  rtest('初始化失败（listTools 抛异常）清理这条连接并交给重连，不留两条连接', (t) async {
    net.failNext = 0;
    final broken = FakeClient()..failOnListTools = true;
    final good = FakeClient();
    var n = 0;
    r = RemoteTerminal(params: params, connector: (p) async => n++ == 0 ? broken : good);
    // 真实异步：失败路径里 `await sub.cancel()` 在 fake async 下不会自己继续（flutter_test 的已知限制）
    final err = await t.runAsync(() async {
      try {
        await r.connect();
      } catch (e) {
        return e;
      }
      return null;
    });
    expect(err, isA<StateError>(), reason: '首次连接失败直接抛给调用方');
    expect(broken.closed, isTrue, reason: '半初始化的连接要关掉');
    // 首次连接失败直接抛给调用方，不进入自动重连
    await t.pump(const Duration(seconds: 10));
    expect(n, 1);
  });

  rtest('用户退出时还在建连：迟到的连接立刻关掉，不复活、不留订阅', (t) async {
    net.hold = Completer<void>();
    final pending = r.connect();
    await t.pump();
    r.close();
    net.hold!.complete();
    await pending;
    await t.pump();
    expect(net.clients.single.closed, isTrue);
    expect(r.state.value, LinkState.closed);
    await t.pump(const Duration(seconds: 60));
    expect(net.attempts, 1, reason: '关闭后不能再重连');
  });

  rtest('宿主机拒绝换会话（SwitchFailed）：按请求编号认领，别的错误不会误伤', (t) async {
    await connectAndAttach(t, 1);
    r.attach(99);
    await t.pump();
    final op = r.lastEnterId;
    expect(r.failureFor(op), isNull);
    // 普通 Error（比如读文件失败）不是换会话失败
    net.current.emit(const HostEvent.error(message: '读文件失败'));
    await t.pump();
    expect(r.failureFor(op), isNull);
    expect(r.flowFailures.value, 0);
    net.current.emit(const HostEvent.switchFailed(message: 'no such session'));
    await t.pump();
    expect(r.failureFor(op), 'no such session');
    expect(r.flowFailures.value, 1);
  });

  rtest('连续两次相同的错误都会通知界面（队列满提示不能只弹一次）', (t) async {
    await r.connect();
    final seen = <String?>[];
    r.lastError.addListener(() => seen.add(r.lastError.value));
    net.current.emit(const HostEvent.error(message: 'terminal is not accepting input'));
    await t.pump();
    net.current.emit(const HostEvent.error(message: 'terminal is not accepting input'));
    await t.pump();
    expect(seen.where((e) => e == 'terminal is not accepting input').length, 2);
  });

  rtest('重连回到原会话：快照到达前输入不放开，到达后继续用同一个会话号', (t) async {
    await connectAndAttach(t, 5);
    net.current.emit(const HostEvent.closed(reason: 'wifi'));
    await t.pump();
    expect(r.inputReady, isFalse);
    type('a');
    expect(r.inputDropped.value, 1, reason: '断线期间的输入丢弃并提示，绝不缓存后补发');
    await t.pump(const Duration(seconds: 2));
    expect(net.current.calls, contains('attach:5'), reason: '重连后自动回到原会话');
    expect(r.inputReady, isFalse, reason: '快照还没到');
    net.current.emit(attached(5));
    await t.pump();
    net.current.emit(snapshot());
    await t.pump();
    type('b');
    expect(net.current.inputs.single.$1, 5);
    expect(net.current.inputs.single.$2, [0x62]);
  });

  rtest('排在请求队列里的写入：调用方已经放弃就不发出去；已经在途的不受影响（R16-09）', (t) async {
    await r.connect();
    final c = net.current;
    // 前一个请求（读文件）一直没有应答，卡住队列
    final first = r.readFile('p', 'a.md');
    await t.pump();
    expect(c.calls, contains('readFile:a.md'));
    var abandoned = false;
    final write = r.writeFile('p', 'a.md', [1, 2, 3], 'rev1', cancelled: () => abandoned);
    var cancelledWrite = false;
    write.then((_) {}, onError: (Object e) {
      cancelledWrite = e is CancelledRequest;
    });
    await t.pump();
    expect(c.calls.where((x) => x.startsWith('writeFile')), isEmpty, reason: '前一个请求还没应答，写入还在排队');
    abandoned = true; // 用户确认放弃修改并退出页面
    // 前一个请求现在才应答：轮到写入，但它已经被取消，不能发出
    c.emit(HostEvent.file(project: 'p', path: 'a.md', size: BigInt.zero, truncated: false, binary: false, data: Uint8List(0), rev: 'r'));
    await first;
    await t.pump();
    await t.pump(const Duration(milliseconds: 50));
    expect(c.calls.where((x) => x.startsWith('writeFile')), isEmpty, reason: '放弃之后，排队中的写入不能发给宿主机');
    expect(cancelledWrite, isTrue, reason: '调用方应当收到“已取消”');
  });

  rtest('没有被取消的写入照常发出（取消只对放弃的那一个生效）', (t) async {
    await r.connect();
    final c = net.current;
    final write = r.writeFile('p', 'a.md', [9], 'rev1', cancelled: () => false);
    await t.pump();
    expect(c.calls, contains('writeFile:a.md'));
    c.emit(HostEvent.written(project: 'p', path: 'a.md', size: BigInt.one, rev: 'rev2'));
    expect((await write).rev, 'rev2');
  });

  // ---- 项目列表的两段式合并（骨架不覆盖已有 git 信息） ----

  ProjectInfo proj(String id, {String? branch, bool dirty = false, String? lastCommit}) =>
      ProjectInfo(
        id: id,
        name: id,
        relPath: '.',
        branch: branch,
        dirty: dirty,
        lastCommit: lastCommit,
      );

  rtest('骨架不覆盖已有的分支与改动标记', (t) async {
    await r.connect();
    final c = net.current;
    // 先收到完整列表：有分支、有改动
    c.emit(HostEvent.projects(list: [
      proj('p1', branch: 'main', dirty: true, lastCommit: 'abc 提交'),
    ]));
    await t.pump();
    expect(r.projects.value.single.branch, 'main');
    expect(r.projects.value.single.dirty, isTrue);
    // 再收到骨架：git 字段为空，不能把上面已经显示的抹掉
    c.emit(HostEvent.projects(list: [proj('p1')]));
    await t.pump();
    expect(r.projects.value.single.branch, 'main', reason: '骨架的“空”不代表干净');
    expect(r.projects.value.single.dirty, isTrue);
    expect(r.projects.value.single.lastCommit, 'abc 提交');
  });

  rtest('完整列表正常覆盖骨架', (t) async {
    await r.connect();
    final c = net.current;
    c.emit(HostEvent.projects(list: [proj('p1')]));
    await t.pump();
    expect(r.projects.value.single.branch, isNull);
    c.emit(HostEvent.projects(list: [
      proj('p1', branch: 'dev', dirty: false, lastCommit: 'def 提交'),
    ]));
    await t.pump();
    expect(r.projects.value.single.branch, 'dev');
    expect(r.projects.value.single.lastCommit, 'def 提交');
  });

  rtest('已关闭的项目不残留', (t) async {
    await r.connect();
    final c = net.current;
    c.emit(HostEvent.projects(list: [
      proj('p1', branch: 'main'),
      proj('p2', branch: 'main'),
    ]));
    await t.pump();
    expect(r.projects.value.length, 2);
    c.emit(HostEvent.projects(list: [proj('p2', branch: 'main')]));
    await t.pump();
    expect(r.projects.value.length, 1);
    expect(r.projects.value.single.id, 'p2');
  });

  // ---- 接管本机其他终端里的 AI CLI（0.3.0 #14） ----

  rtest('listExternal 发出请求；拿到列表后 externals 更新', (t) async {
    await r.connect();
    final c = net.current;
    r.listExternal();
    expect(c.calls, contains('listExternal'));
    c.emit(HostEvent.externals(list: [
      ExternalInfo(
        pid: 123,
        started: 1700000000,
        tool: 'claude',
        cwd: '/tmp/proj',
        sessionId: 'sess-1',
        confirmed: true,
        status: ExternalStatus.idle,
        tty: 'ttys001',
      ),
    ]));
    await t.pump();
    expect(r.externals.value.length, 1);
    expect(r.externals.value.single.tool, 'claude');
    expect(r.externalsLoaded.value, isTrue);
  });

  rtest('takeover：没有会话 ID 不能接管；有则发出请求', (t) async {
    await r.connect();
    final c = net.current;
    ExternalInfo info({String? sessionId}) => ExternalInfo(
          pid: 123,
          started: 1700000000,
          tool: 'claude',
          cwd: '/tmp/proj',
          sessionId: sessionId,
          confirmed: sessionId != null,
          status: ExternalStatus.idle,
          tty: 'ttys001',
        );
    // 没有会话 ID：不能接管
    expect(r.takeover(info()), isFalse);
    expect(c.calls.where((x) => x.startsWith('takeover')), isEmpty);
    // 有会话 ID：发出接管请求
    expect(r.takeover(info(sessionId: 'sess-1')), isTrue);
    expect(c.calls, contains('takeover:claude:123'));
  });

  rtest('takeover 被宿主机拒绝（进程已变、会话 ID 不符…）：失败记在这次请求上，终端页据此提示并退回列表', (t) async {
    await r.connect();
    final info = ExternalInfo(
      pid: 123,
      started: 1700000000,
      tool: 'claude',
      cwd: '/tmp/proj',
      sessionId: 'sess-1',
      confirmed: true,
      status: ExternalStatus.idle,
      tty: 'ttys001',
    );
    expect(r.takeover(info), isTrue);
    await t.pump();
    final op = r.lastEnterId;
    expect(op, isNonZero, reason: '接管和新建会话一样是“进入会话”的请求，终端页按它认领失败');
    expect(r.failureFor(op), isNull);
    net.current.emit(const HostEvent.switchFailed(message: 'the process changed since you looked'));
    await t.pump();
    expect(r.failureFor(op), 'the process changed since you looked');
    expect(r.flowFailures.value, 1);
  });
  test('连着时持有前台服务，断线重连期间不放，关闭才放', () async {
    final calls = <String>[];
    final net = FakeNet();
    final t = RemoteTerminal(params: params, connector: net.connect)
      ..keepAlive = KeepAlive(invoke: (m) async => calls.add(m), supported: true);
    await t.connect();
    expect(calls, ['start']);
    t.debugConnectionLost('断了');
    await pumpEventQueue();
    expect(calls, ['start']);
    t.close();
    await pumpEventQueue();
    expect(calls, ['start', 'stop']);
  });

}
