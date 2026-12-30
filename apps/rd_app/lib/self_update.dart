import 'dart:io';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:path_provider/path_provider.dart';

import 'app_env.dart';
import 'src/rust/api/update.dart';
import 'i18n.dart';

/// 在线更新（仅 Android 且构建时写入了更新公钥）：后台下载验签后的 APK，用户点“安装”才交给系统安装器。
const defUpdateKey = String.fromEnvironment('RD_UPDATE_KEY');

const _channel = MethodChannel('rustdev/update');

/// 自动检查的最短间隔。
const _every = Duration(hours: 6);

class SelfUpdate {
  SelfUpdate({
    Future<DownloadedUpdate?> Function()? fetch,
    Future<String?> Function(String path)? install,
    bool? enabled,
  }) : _fetch = fetch ?? _download,
       _install = install ?? _openInstaller,
       enabled = enabled ??
           (Platform.isAndroid && defUpdateKey.isNotEmpty && defServer.startsWith('wss://'));

  static SelfUpdate instance = SelfUpdate();

  /// 弹窗要挂在最上层路由上，与当时停在哪个页面无关。
  final navigatorKey = GlobalKey<NavigatorState>();

  final bool enabled;
  final Future<DownloadedUpdate?> Function() _fetch;
  final Future<String?> Function(String path) _install;

  Future<DownloadedUpdate?>? _running;
  DateTime? _checked;
  bool _showing = false;

  static Future<DownloadedUpdate?> _download() async {
    final cache = await getApplicationCacheDirectory();
    return updateFetch(
      serverUrl: defServer,
      keyHex: defUpdateKey,
      currentVersion: appVersion,
      dir: '${cache.path}/update',
    );
  }

  static Future<String?> _openInstaller(String path) =>
      _channel.invokeMethod<String>('install', path);

  /// 查一次并在有新版本时下载；同时发起的多次调用共用一次下载。失败抛出。
  Future<DownloadedUpdate?> fetch() {
    _checked = DateTime.now();
    return _running ??= _fetch().whenComplete(() => _running = null);
  }

  /// 启动和回到前台时调用：没有新版本或出错都不打扰用户。
  Future<void> checkInBackground() async {
    final last = _checked;
    if (!enabled || (last != null && DateTime.now().difference(last) < _every)) return;
    try {
      final update = await fetch();
      if (update != null) await prompt(update);
    } catch (e) {
      debugPrint('update check failed: $e');
    }
  }

  Future<void> prompt(DownloadedUpdate update) async {
    final context = navigatorKey.currentContext;
    if (context == null || !context.mounted || _showing) return;
    _showing = true;
    try {
      final ok = await showDialog<bool>(
        context: context,
        builder: (ctx) => AlertDialog(
          title: Text(tr('有新版本', 'Update available')),
          content: Text(tr('版本 ${update.version} 已下载（当前 $appVersion）。\n安装时应用会重启，终端会话在宿主机上继续运行。', 'Version ${update.version} is downloaded (you have $appVersion).\nThe app restarts during installation; terminal sessions keep running on the host.')),
          actions: [
            TextButton(onPressed: () => Navigator.of(ctx).pop(false), child: Text(tr('稍后', 'Later'))),
            FilledButton(onPressed: () => Navigator.of(ctx).pop(true), child: Text(tr('安装', 'Install'))),
          ],
        ),
      );
      if (ok == true) await _startInstall(update.path);
    } finally {
      _showing = false;
    }
  }

  Future<void> _startInstall(String path) async {
    String? message;
    try {
      if (await _install(path) == 'need_permission') {
        message = tr('请先允许 RustDev 安装应用，返回后在“账号与设备”里点“检查新版本”', 'Allow RustDev to install apps, then go back and tap “Check for updates” in “Account & devices”');
      }
    } catch (e) {
      message = tr('无法打开安装器：$e', 'Could not open the installer: $e');
    }
    final context = navigatorKey.currentContext;
    if (message != null && context != null && context.mounted) {
      ScaffoldMessenger.of(context).showSnackBar(SnackBar(content: Text(message)));
    }
  }
}
