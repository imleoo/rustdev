import 'dart:io' show Platform;

import 'package:flutter/foundation.dart';
import 'package:flutter_local_notifications/flutter_local_notifications.dart';
import 'i18n.dart';

/// 本地通知（推送第 0 步）：宿主机检测到“会话在等你”时弹通知。
///
/// 只在 Android 上工作，其他平台（桌面调试、单元测试）所有方法都是空操作。
/// 通知弹不出来（没授权、插件异常）不影响终端本身，错误只记日志。
class Notifier {
  Notifier._();
  static final Notifier instance = Notifier._();

  final _plugin = FlutterLocalNotificationsPlugin();
  bool _initialized = false;

  bool get _supported => !kIsWeb && Platform.isAndroid;

  /// 初始化插件、创建通知渠道。很快就结束，可以在 `runApp` 之前等它。
  /// 权限弹窗不在这里：它要等用户点选，放在启动路径上会让界面一直黑着，见 [requestPermission]。
  Future<void> init() async {
    if (_initialized || !_supported) return;
    try {
      await _plugin.initialize(
        const InitializationSettings(
          android: AndroidInitializationSettings('ic_stat_rd'),
        ),
      );
      _initialized = true;
    } catch (e) {
      debugPrint('通知初始化失败：$e');
    }
  }

  /// 请求通知权限（Android 13+ 会弹系统对话框，等用户选择）。不要在 `runApp` 之前等它。
  Future<void> requestPermission() async {
    if (!_initialized) return;
    try {
      await _plugin
          .resolvePlatformSpecificImplementation<
            AndroidFlutterLocalNotificationsPlugin
          >()
          ?.requestNotificationsPermission();
    } catch (e) {
      debugPrint('请求通知权限失败：$e');
    }
  }

  /// “会话在等你”通知。[tool] 是工具名。点击通知只是打开 App——
  /// 宿主机目前只知道外部进程在等，不带会话号，无法直接跳到某个会话。
  Future<void> sessionWaiting({required String tool}) async {
    if (!_initialized) return;
    try {
      await _plugin.show(
        0, // 固定 id：新的通知覆盖旧的，通知栏里只留一条
        tr('会话在等你', 'A session needs you'),
        tr('$tool 会话已完成，等你继续。', 'The $tool session finished and is waiting for you.'),
        NotificationDetails(
          android: AndroidNotificationDetails(
            'session_waiting',
            tr('会话提醒', 'Session alerts'),
            channelDescription: tr('AI CLI 会话从忙变闲时提醒', 'Alerts when an AI CLI session goes from busy to idle'),
            importance: Importance.high,
            priority: Priority.high,
          ),
        ),
      );
    } catch (e) {
      debugPrint('弹通知失败：$e');
    }
  }
}
