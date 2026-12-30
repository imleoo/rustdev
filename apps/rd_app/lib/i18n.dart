// 界面语言：跟随系统 / 中文 / English。文案就地写成 tr('中文', 'English')，
// 没有 BuildContext 的地方（通知、连接层）也能用。
import 'package:flutter/widgets.dart';
import 'package:shared_preferences/shared_preferences.dart';

enum AppLanguage { system, zh, en }

const _prefsKey = 'language';

/// 用户的选择。
final appLanguage = ValueNotifier<AppLanguage>(AppLanguage.system);

/// 当前是否显示中文。加载设置之前按中文。
bool get isZh => _zh;
bool _zh = true;

String tr(String zh, String en) => _zh ? zh : en;

/// 按选择和系统语言重算当前语言，返回它是否变了。
bool resolveLanguage() {
  final zh = switch (appLanguage.value) {
    AppLanguage.zh => true,
    AppLanguage.en => false,
    AppLanguage.system => WidgetsBinding.instance.platformDispatcher.locale.languageCode == 'zh',
  };
  final changed = zh != _zh;
  _zh = zh;
  return changed;
}

Future<void> loadLanguage() async {
  final saved = (await SharedPreferences.getInstance()).getString(_prefsKey);
  appLanguage.value = AppLanguage.values.asNameMap()[saved] ?? AppLanguage.system;
  resolveLanguage();
}

Future<void> setLanguage(AppLanguage language) async {
  appLanguage.value = language;
  resolveLanguage();
  await (await SharedPreferences.getInstance()).setString(_prefsKey, language.name);
}
