import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

/// 屏幕方向：整个 App 锁定竖屏，只有“我的宿主机”页跟随系统旋转（系统自己的旋转锁照样生效）。
final routeObserver = RouteObserver<PageRoute<dynamic>>();

void followSystemOrientation() => unawaited(SystemChrome.setPreferredOrientations(const []));

void lockPortrait() => unawaited(SystemChrome.setPreferredOrientations(const [DeviceOrientation.portraitUp]));

const _screen = MethodChannel('rustdev/screen');

/// 屏保状态：屏幕常亮、藏起系统栏。
Future<void> setScreensaverMode(bool on) async {
  await SystemChrome.setEnabledSystemUIMode(on ? SystemUiMode.immersiveSticky : SystemUiMode.edgeToEdge);
  try {
    await _screen.invokeMethod<void>('keepOn', on);
  } on MissingPluginException {
    // 没有原生侧（测试、其他平台）
  }
}
