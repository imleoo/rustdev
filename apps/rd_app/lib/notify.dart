import 'package:flutter_local_notifications/flutter_local_notifications.dart';

/// 本地通知（推送第 0 步）：宿主机检测到“会话在等你”时弹通知，点击回到该会话。
///
/// Android 13+ 需要运行时请求通知权限；通知渠道在初始化时创建。
class Notifier {
  Notifier._();
  static final Notifier instance = Notifier._();

  final _plugin = FlutterLocalNotificationsPlugin();
  bool _initialized = false;

  /// 初始化：创建通知渠道（Android）并请求权限。应在 App 启动时调用一次。
  Future<void> init() async {
    if (_initialized) return;
    const android = AndroidInitializationSettings('@mipmap/ic_launcher');
    await _plugin.initialize(
      const InitializationSettings(android: android),
      onDidReceiveNotificationResponse: _onTap,
    );
    // Android 13+：请求通知权限（POST_NOTIFICATIONS）
    final androidImpl = _plugin.resolvePlatformSpecificImplementation<
        AndroidFlutterLocalNotificationsPlugin>();
    await androidImpl?.requestNotificationsPermission();
    _initialized = true;
  }

  /// “会话在等你”通知。[session] 非空表示宿主机的 PTY 会话，[tool] 是工具名。
  Future<void> sessionWaiting({int? session, required String tool}) async {
    await _plugin.show(
      0, // 固定 id：新的通知覆盖旧的，通知栏里只留一条
      '会话在等你',
      '$tool 会话已完成，等你继续。',
      const NotificationDetails(
        android: AndroidNotificationDetails(
          'session_waiting',
          '会话提醒',
          channelDescription: 'AI CLI 会话从忙变闲时提醒',
          importance: Importance.high,
          priority: Priority.high,
        ),
      ),
      payload: session?.toString(),
    );
  }

  static void _onTap(NotificationResponse response) {
    // 点击通知回到对应会话：payload 是会话号。通过全局导航键打开终端页。
    final session = int.tryParse(response.payload ?? '');
    if (session != null) {
      pendingSession = session;
    }
  }

  /// 通知点击后待打开的会话号；首页/会话页读到后清除并导航。
  static int? pendingSession;
}