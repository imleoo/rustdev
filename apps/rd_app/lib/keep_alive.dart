// 连着宿主机时开一个 Android 前台服务（路线图 #9）：切后台、锁屏、从最近任务划掉之后
// 进程不被冻结或回收，连接里的“会话在等你”才能弹出通知。
// 进程被强行停止或被厂商清理后台时无法保证。
import 'dart:io' show Platform;

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';

class KeepAlive {
  KeepAlive({Future<void> Function(String method)? invoke, bool? supported})
      : _invoke = invoke ?? const MethodChannel('rustdev/keep_alive').invokeMethod<void>,
        _supported = supported ?? (!kIsWeb && Platform.isAndroid);

  static KeepAlive instance = KeepAlive();

  final Future<void> Function(String method) _invoke;
  final bool _supported;
  final Set<Object> _holders = {};

  /// [owner] 需要保持连接。第一次登记就启动服务；用户从通知里停掉后，新的连接会再启动它。
  Future<void> acquire(Object owner) async {
    if (!_supported || !_holders.add(owner)) return;
    await _call('start');
  }

  /// 最后一个持有者放手后停止服务。
  Future<void> release(Object owner) async {
    if (!_holders.remove(owner) || _holders.isNotEmpty) return;
    await _call('stop');
  }

  Future<void> _call(String method) async {
    try {
      await _invoke(method);
    } catch (e) {
      debugPrint('前台服务 $method 失败：$e');
    }
  }
}
