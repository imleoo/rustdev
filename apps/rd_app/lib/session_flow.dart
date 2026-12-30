import 'dart:collection';
import 'i18n.dart';

/// 终端要宿主机做的一件“换会话”的事。
enum FlowKind { attach, create, detach }

class FlowOp {
  FlowOp.attach(int this.target, {required this.send}) : kind = FlowKind.attach;
  FlowOp.create({required this.send})
      : kind = FlowKind.create,
        target = null;
  FlowOp.detach({required this.send})
      : kind = FlowKind.detach,
        target = null;

  final FlowKind kind;

  /// 挂接的目标会话；新建、摘除时为空
  final int? target;

  /// 把请求发给宿主机；连接已断开（或发送出错）时返回 `false`
  final bool Function() send;

  /// 提交时分配的编号：界面据此认领“自己那一次”的失败，别人的失败不会让自己的页面退出。
  int id = 0;

  /// 因断线重发过几次；一直挂不上不能无限占着队首。
  int attempts = 0;
}

/// 手机端终端“挂接哪个会话”的状态机，纯逻辑，不碰网络和界面。
///
/// 为什么要它：挂接、新建、摘除的应答（Attached、Snapshot、Detached）和请求之间没有编号，
/// 用几个布尔标志去猜“这个回执属于哪次请求”，在快速进出会话、断线重连时总会漏掉一种组合。
///
/// 做法：
/// - 请求排队，**同一时刻只有一个在途**，回执只对应队头那一个；
/// - 在途请求超过 [timeout] 没有回执，就不能再信这条连接上之后的任何回执（迟到的回执会被当成后一个请求的）：
///   按“连接丢了”处理，由持有者断开重连，旧连接上的回执随连接一起消失；
/// - 换会话失败由宿主机专门的 `SwitchFailed` 报告，别的请求的错误碰不到这里。
class SessionFlow {
  SessionFlow({required this.reattach, this.timeout = const Duration(seconds: 15)});

  /// 重连后挂回 [want] 要用的请求
  final FlowOp Function(int session) reattach;
  final Duration timeout;

  final Queue<FlowOp> _queue = Queue();
  FlowOp? _cur;
  DateTime _curAt = DateTime.fromMillisecondsSinceEpoch(0);
  bool _accepted = false; // 在途的挂接/新建已经收到 Attached，等快照
  bool _skipSnapshot = false;
  int _nextId = 1;

  /// 宿主机当前挂着的会话（最后一次被接受的 Attached）；重连时挂回它。
  int? want;

  /// 屏幕内容属于哪个会话（最后一次被接受的 Attached）
  int? shown;

  /// 屏幕已经是 [want] 的最新快照，且之后没有新的切换请求：此时输入才有可信的去处。
  bool live = false;

  /// 失败的请求编号 → 原因。界面用自己那次请求的编号来认领。
  final Map<int, String> failures = {};

  /// 最近一次提交的“要进入某个会话”（挂接/新建）请求的编号；终端页创建时取它。
  int lastEnterId = 0;

  bool get busy => _cur != null || _queue.isNotEmpty;

  /// 提交一个请求，返回它的编号。一提交输入就关闭：用户的意图已经变了，旧会话不能再收到输入。
  int request(FlowOp op) {
    op.id = _nextId++;
    if (op.kind != FlowKind.detach) lastEnterId = op.id;
    live = false;
    if (op.kind == FlowKind.detach) {
      // 还没开始的挂接/新建不用做了；已经在途的做完再摘除（宿主机已经在处理它）
      _queue.removeWhere((o) => o.kind != FlowKind.detach);
    }
    _queue.add(op);
    _pump();
    return op.id;
  }

  bool _trySend(FlowOp op) {
    try {
      return op.send();
    } catch (_) {
      return false; // 同步发送出错（连接刚好关闭）：和断线同样处理
    }
  }

  void _pump() {
    while (_cur == null && _queue.isNotEmpty) {
      final op = _queue.removeFirst();
      if (!_trySend(op)) {
        switch (op.kind) {
          case FlowKind.attach:
            _queue.addFirst(op); // 留在队首，重连后重发
            return;
          case FlowKind.create:
            _fail(op, tr('连接已断开，新会话没有创建', 'Disconnected; the new session was not created'));
          case FlowKind.detach:
            want = null; // 连接都断了，宿主机侧已经没有这条挂接，重连时也不要挂回去
        }
        continue;
      }
      _cur = op;
      _curAt = DateTime.now();
      _accepted = false;
      if (op.kind == FlowKind.detach) want = null;
    }
  }

  /// 收到 Attached。返回 `true` 表示它属于当前请求、应当切换屏幕；`false` 表示丢弃（它的快照也会被丢弃）。
  bool onAttached(int session) {
    final c = _cur;
    final mine = c != null && !_accepted && (c.kind == FlowKind.create || (c.kind == FlowKind.attach && c.target == session));
    if (!mine) {
      _skipSnapshot = true;
      return false;
    }
    _accepted = true;
    shown = session;
    want = session;
    return true;
  }

  /// 收到整屏快照。返回 `true` 表示应当应用到屏幕。
  bool onSnapshot() {
    if (_skipSnapshot) {
      _skipSnapshot = false;
      return false;
    }
    if (_cur != null && _accepted) {
      _cur = null;
      _accepted = false;
      live = _queue.isEmpty && want != null;
      _pump();
      return true;
    }
    // 宿主机在本连接太慢时单独下发的重同步快照：当前挂着的会话照常应用
    return _cur == null && want != null && shown == want;
  }

  void onDetached() {
    if (_cur?.kind == FlowKind.detach) {
      _cur = null;
      live = false;
      _pump();
    }
    // 其余是已经被取代的摘除的迟到回执，不动状态
  }

  /// 宿主机报告换会话失败（`SwitchFailed`）：在途的挂接/新建还没收到 Attached 时，它就是这个请求失败了。
  void onSwitchFailed(String message) {
    final c = _cur;
    if (c == null || _accepted || c.kind == FlowKind.detach) return;
    _cur = null;
    if (c.kind == FlowKind.attach) want = null; // 要挂的会话不存在或挂不上，不再把它当作重连目标
    _fail(c, message);
    _pump();
  }

  /// 会话在宿主机上结束了。
  void onExited(int session) {
    if (session == want) {
      want = null;
      live = false;
    }
  }

  /// 在途请求超过 [timeout] 没有回执：按连接丢了处理，返回 `true`，调用方必须断开这条连接并重连——
  /// 不断开的话，这个请求迟到的回执会被当成后一个请求的。
  bool checkTimeout([DateTime? now]) {
    if (_cur == null) return false;
    if ((now ?? DateTime.now()).difference(_curAt) < timeout) return false;
    onConnectionLost(timedOut: true);
    return true;
  }

  void onConnectionLost({bool timedOut = false}) {
    live = false;
    _skipSnapshot = false;
    final c = _cur;
    final accepted = _accepted;
    _cur = null;
    _accepted = false;
    if (c == null) return;
    // 后面排着摘除：用户已经离开这个会话，没必要再挂回去（也不能让它占着队首，挡住后面真正要进的会话）
    final superseded = _queue.any((o) => o.kind == FlowKind.detach);
    switch (c.kind) {
      case FlowKind.attach:
        if (superseded) {
          want = null; // 用户已经离开：重连后宿主机侧没有这条挂接，也不再把它当重连目标
          break;
        }
        // 没收到 Attached：重连后原样重发；已经挂上、只差快照：重连后重新挂接，同样会得到整屏快照
        final retry = accepted && want != null ? (reattach(want!)..id = c.id) : c;
        retry.attempts = c.attempts + 1;
        if (retry.attempts > 3) {
          want = null;
          _fail(c, tr('多次重连后仍然无法挂接这个会话', 'Still cannot attach to this session after several reconnects'));
        } else {
          _queue.addFirst(retry);
        }
      case FlowKind.create:
        if (accepted && want != null) {
          if (superseded) {
            want = null;
          } else {
            _queue.addFirst(reattach(want!)..id = c.id); // 会话已经创建出来了（收到过 Attached）：重连后挂回它
          }
        } else {
          _fail(c, timedOut ? tr('宿主机没有应答，新会话是否创建未知，请回到列表确认', 'The host did not respond; check the list to see whether the session was created') : tr('连接中断，新会话是否创建未知，请回到列表确认', 'Connection lost; check the list to see whether the session was created'));
        }
      case FlowKind.detach:
        want = null;
    }
  }

  /// 重新连上：没有别的请求在排时，挂回原来的会话；然后继续处理排着的请求。
  void onReconnected() {
    final w = want;
    if (_cur == null && w != null && _queue.isEmpty) _queue.add(reattach(w)..id = lastEnterId); // 挂回失败时由当前页面认领
    _pump();
  }

  void _fail(FlowOp op, String message) {
    live = false;
    failures[op.id] = message;
  }
}
