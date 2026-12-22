// 前台服务的启停时机；原生侧要在真机上验证。
import 'package:flutter_test/flutter_test.dart';
import 'package:rd_app/keep_alive.dart';

void main() {
  test('第一个连接启动服务，最后一个断开才停止', () async {
    final calls = <String>[];
    final k = KeepAlive(invoke: (m) async => calls.add(m), supported: true);
    final a = Object(), b = Object();
    await k.acquire(a);
    await k.acquire(a); // 同一持有者重复登记不重复启动
    expect(calls, ['start']);
    await k.acquire(b); // 新连接再发一次启动：用户可能已从通知里停掉服务
    await k.release(a);
    expect(calls, ['start', 'start']);
    await k.release(b);
    await k.release(b);
    expect(calls, ['start', 'start', 'stop']);
  });

  test('原生侧出错不影响连接；非 Android 什么都不做', () async {
    final a = Object();
    final k = KeepAlive(invoke: (_) async => throw StateError('boom'), supported: true);
    await k.acquire(a);
    await k.release(a);
    final calls = <String>[];
    final other = KeepAlive(invoke: (m) async => calls.add(m), supported: false);
    await other.acquire(a);
    await other.release(a);
    expect(calls, isEmpty);
  });
}
