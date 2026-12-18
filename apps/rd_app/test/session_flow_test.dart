import 'package:flutter_test/flutter_test.dart';
import 'package:rd_app/session_flow.dart';

/// 记录发出了哪些请求的小工具
class _Wire {
  final sent = <String>[];
  bool up = true;
  bool throws = false;
  bool _ok(String what) {
    if (throws) throw StateError('closed');
    if (up) sent.add(what);
    return up;
  }

  FlowOp attach(int s) => FlowOp.attach(s, send: () => _ok('attach$s'));
  FlowOp create() => FlowOp.create(send: () => _ok('create'));
  FlowOp detach() => FlowOp.detach(send: () => _ok('detach'));
}

SessionFlow _flow(_Wire w, {Duration timeout = const Duration(seconds: 15)}) => SessionFlow(reattach: w.attach, timeout: timeout);

void main() {
  test('正常挂接：快照到达后才可输入', () {
    final w = _Wire();
    final f = _flow(w);
    f.request(w.attach(1));
    expect(f.live, isFalse);
    expect(f.onAttached(1), isTrue);
    expect(f.live, isFalse, reason: '屏幕还没有快照');
    expect(f.onSnapshot(), isTrue);
    expect(f.live, isTrue);
    expect(f.want, 1);
  });

  test('连续新建 A、B，A 的回执迟到后断线：重连不会挂回 A 去给 B 的页面用', () {
    final w = _Wire();
    final f = _flow(w);
    f.request(w.create()); // A
    f.request(w.detach()); // 退出 A 的页面
    f.request(w.create()); // 新建 B
    expect(w.sent, ['create'], reason: '请求串行化：现在只发出了 A 的新建');
    f.onAttached(10); // A
    f.onSnapshot();
    expect(f.live, isFalse, reason: '后面还有请求排着，用户的意图已经不是 A');
    expect(w.sent, ['create', 'detach']);
    f.onConnectionLost(); // 在 Detached 回执之前断线：摘除视为已发生，B 的新建留着
    expect(f.want, isNull, reason: '重连目标不能还是 A');
    w.sent.clear();
    f.onReconnected();
    expect(w.sent, ['create'], reason: '重连后继续做用户最后要的事：新建 B，而不是挂回 A');
  });

  test('别的请求的错误不会碰挂接状态；退出后新建 B，A 迟到的回执不会污染 B', () {
    final w = _Wire();
    final f = _flow(w);
    final a = f.request(w.attach(1));
    // 别的请求的错误走普通 Error，状态机根本收不到；在途的挂接保持在途
    expect(f.busy, isTrue);
    f.request(w.detach());
    f.request(w.create());
    expect(f.onAttached(1), isTrue, reason: 'A 的回执属于在途的 A');
    expect(f.onSnapshot(), isTrue);
    expect(f.live, isFalse);
    f.onDetached();
    expect(f.onAttached(10), isTrue);
    expect(f.onSnapshot(), isTrue);
    expect(f.want, 10);
    expect(f.live, isTrue);
    expect(f.failures.containsKey(a), isFalse);
  });

  test('R7-01：A 超时、摘除超时后新建 B，迟到的 A 回执不能当成 B 的；重连后不会挂回 A', () {
    final w = _Wire();
    final f = _flow(w, timeout: const Duration(seconds: 1));
    final later = DateTime.now().add(const Duration(seconds: 2));
    f.request(w.create()); // A（宿主机其实会创建出 id=10）
    f.request(w.detach());
    expect(f.checkTimeout(later), isTrue, reason: '创建超时：这条连接不能再信，要断开重连');
    expect(f.failures.values.single, contains('是否创建未知'));
    // 持有者断开连接：旧连接上的回执随连接消失。摘除在重连后重发
    f.onReconnected();
    f.onDetached();
    f.request(w.create()); // B
    // 旧连接的迟到回执根本不会再出现；新连接上第一个 Attached 才是 B 的
    expect(f.onAttached(20), isTrue);
    expect(f.onSnapshot(), isTrue);
    expect(f.want, 20);
    expect(f.live, isTrue);
    w.sent.clear();
    f.onConnectionLost();
    f.onReconnected();
    expect(w.sent, ['attach20'], reason: '重连挂回的是 B');
  });

  test('R7-01：摘除超时同样按连接丢失处理', () {
    final w = _Wire();
    final f = _flow(w, timeout: const Duration(seconds: 1));
    f.request(w.attach(1));
    f.onAttached(1);
    f.onSnapshot();
    f.request(w.detach());
    expect(f.checkTimeout(DateTime.now().add(const Duration(seconds: 2))), isTrue);
    expect(f.want, isNull);
    f.onReconnected();
    expect(w.sent.where((e) => e.startsWith('attach')).length, 1, reason: '不会把 1 再挂回来');
  });

  test('放弃 A、断线、重连后再挂 A：不重发已放弃的挂接，再次挂接 A 的第一次合法回执必须被接受', () {
    final w = _Wire();
    final f = _flow(w);
    f.request(w.attach(1));
    f.request(w.detach());
    f.onConnectionLost(); // 挂接 A 在途时断线，且用户已经离开：A 不再重发
    w.sent.clear();
    f.onReconnected();
    expect(w.sent, ['detach'], reason: '只补发摘除，不去挂用户已经放弃的 A');
    f.onDetached();
    f.request(w.attach(1));
    expect(f.onAttached(1), isTrue, reason: '再次进入同一个会话：合法的回执不能被吞');
    expect(f.onSnapshot(), isTrue);
    expect(f.live, isTrue);
  });

  test('R8-04：已放弃的 A 一直挂不上，不能挡住后面的 B', () {
    final w = _Wire();
    final f = _flow(w);
    f.request(w.attach(1));
    f.request(w.detach());
    f.request(w.attach(2));
    for (var i = 0; i < 4; i++) {
      f.onConnectionLost();
      f.onReconnected();
    }
    expect(w.sent.where((e) => e == 'attach1').length, 1, reason: 'A 只发过最初那一次');
    expect(w.sent, contains('attach2'));
  });

  test('R8-04：仍然需要的挂接重试有限次后明确失败，不无限占着队首', () {
    final w = _Wire();
    final f = _flow(w);
    final id = f.request(w.attach(1));
    for (var i = 0; i < 5; i++) {
      f.onConnectionLost();
      f.onReconnected();
    }
    expect(f.failures[id], contains('多次重连'));
    expect(f.busy, isFalse);
  });

  test('Attached 与 Snapshot 之间退出再进入：不反复吞回执', () {
    final w = _Wire();
    final f = _flow(w);
    f.request(w.attach(1));
    f.onAttached(1);
    f.request(w.detach()); // 快照还没到就退出
    f.request(w.attach(1));
    expect(f.onSnapshot(), isTrue); // A 的快照
    f.onDetached();
    expect(f.onAttached(1), isTrue);
    expect(f.onSnapshot(), isTrue);
    expect(f.live, isTrue);
    expect(f.failures, isEmpty);
  });

  test('R7-02：A 失败时 B 已排队，失败只归 A，B 照常进行', () {
    final w = _Wire();
    final f = _flow(w);
    final a = f.request(w.attach(1));
    f.request(w.detach());
    final b = f.request(w.attach(2));
    f.onSwitchFailed('no such session'); // A 失败
    expect(f.failures.keys.single, a, reason: '失败属于 A 的编号，B 的页面不会认领它');
    expect(f.failures.containsKey(b), isFalse);
    f.onDetached();
    expect(f.onAttached(2), isTrue);
    expect(f.onSnapshot(), isTrue);
    expect(f.want, 2);
    expect(f.live, isTrue);
  });

  test('旧快照、旧 Detached 都不能取消新目标', () {
    final w = _Wire();
    final f = _flow(w);
    f.request(w.attach(1));
    f.onAttached(1);
    f.onSnapshot();
    f.request(w.detach());
    f.request(w.attach(2));
    f.onDetached();
    f.onAttached(2);
    f.onDetached(); // 迟到的重复 Detached
    expect(f.want, 2);
    f.onSwitchFailed('stale'); // 2 已经收到 Attached：这个失败不属于它
    expect(f.want, 2);
    expect(f.onSnapshot(), isTrue);
    expect(f.live, isTrue);
  });

  test('重连时会话已不存在：明确失败，不继续假装已连接', () {
    final w = _Wire();
    final f = _flow(w);
    f.request(w.attach(1));
    f.onAttached(1);
    f.onSnapshot();
    f.onConnectionLost();
    f.onReconnected();
    f.onSwitchFailed('no such session');
    expect(f.want, isNull);
    expect(f.failures.values.single, 'no such session');
    expect(f.live, isFalse);
  });

  test('新建失败（比如会话数达到上限）有明确的失败结果，且按编号认领', () {
    final w = _Wire();
    final f = _flow(w);
    final id = f.request(w.create());
    f.onSwitchFailed('too many running sessions');
    expect(f.failures[id], 'too many running sessions');
    expect(f.busy, isFalse);
  });

  test('超时后放弃的请求，之后的请求在新连接上照常进行', () {
    final w = _Wire();
    final f = _flow(w, timeout: const Duration(seconds: 1));
    final first = f.request(w.attach(1));
    expect(f.checkTimeout(DateTime.now().add(const Duration(seconds: 2))), isTrue);
    f.onReconnected(); // 挂接 1 留在队首，重连后重发
    expect(f.onAttached(1), isTrue);
    expect(f.onSnapshot(), isTrue);
    expect(f.failures.containsKey(first), isFalse);
  });

  test('断线时新建：不假装创建了', () {
    final w = _Wire()..up = false;
    final f = _flow(w);
    final id = f.request(w.create());
    expect(f.failures.containsKey(id), isTrue);
    expect(f.busy, isFalse);
  });

  test('R7-04：同步发送抛异常按断线处理，挂接请求不丢', () {
    final w = _Wire();
    final f = _flow(w);
    f.request(w.attach(1));
    f.onAttached(1);
    f.onSnapshot();
    f.request(w.detach());
    f.onDetached();
    w.throws = true;
    f.request(w.attach(2)); // 发送时抛 StateError
    expect(f.busy, isTrue, reason: '请求还在队里，没有丢');
    w.throws = false;
    w.sent.clear();
    f.onReconnected();
    expect(w.sent, ['attach2']);
    expect(f.onAttached(2), isTrue);
  });

  test('新建已收到 Attached、快照前断线：会话已存在，重连后挂回它而不是报“创建未知”', () {
    final w = _Wire();
    final f = _flow(w);
    final id = f.request(w.create());
    f.onAttached(30);
    f.onConnectionLost();
    expect(f.failures.containsKey(id), isFalse);
    w.sent.clear();
    f.onReconnected();
    expect(w.sent, ['attach30']);
  });
}
