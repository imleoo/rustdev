import 'dart:async';

import 'package:flutter/material.dart' hide KeepAlive;
import 'package:flutter_localizations/flutter_localizations.dart';

import 'app_env.dart';
import 'home_page.dart';
import 'keep_alive.dart';
import 'licenses.dart';
import 'login_page.dart';
import 'notify.dart';
import 'remote_terminal.dart';
import 'screen.dart';
import 'self_update.dart';
import 'src/rust/api/account.dart';
import 'src/rust/api/simple.dart';
import 'src/rust/frb_generated.dart';
import 'theme.dart';
import 'i18n.dart';

Future<void> main() async {
  WidgetsFlutterBinding.ensureInitialized();
  lockPortrait();
  await RustLib.init();
  registerRustLicenses();
  await loadLanguage();
  // 本地通知（推送第 0 步）：先初始化渠道；权限弹窗要等用户点选，放到界面出来之后再请求
  await Notifier.instance.init();
  // 宿主机和账号服务的提示在原生侧生成，语言要跟着界面走
  void syncLanguage() => setUiLanguage(zh: isZh);
  syncLanguage();
  appLanguage.addListener(syncLanguage);
  runApp(const RustDevApp());
  unawaited(Notifier.instance.requestPermission());
  // 启动时查一次更新，之后回到前台时再查（引擎常驻时应用可能几天不重启）
  AppLifecycleListener(onResume: () => unawaited(SelfUpdate.instance.checkInBackground()));
  unawaited(SelfUpdate.instance.checkInBackground());
}

class RustDevApp extends StatefulWidget {
  const RustDevApp({super.key, @visibleForTesting this.home = const BootPage()});
  final Widget home;

  @override
  State<RustDevApp> createState() => _RustDevAppState();
}

class _RustDevAppState extends State<RustDevApp> with WidgetsBindingObserver {
  final _messenger = GlobalKey<ScaffoldMessengerState>();

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
    appLanguage.addListener(_relabel);
  }

  @override
  void dispose() {
    WidgetsBinding.instance.removeObserver(this);
    appLanguage.removeListener(_relabel);
    super.dispose();
  }

  /// 跟随系统时，手机换语言也要跟着换。
  @override
  void didChangeLocales(List<Locale>? locales) {
    if (resolveLanguage()) {
      setUiLanguage(zh: isZh);
      _relabel();
    }
  }

  /// 文案是直接用 tr() 取的，页面并不订阅语言变化：整棵树标记重建，路由栈和页面状态都保留。
  void _relabel() {
    void rebuild(Element e) {
      e.markNeedsBuild();
      e.visitChildren(rebuild);
    }

    // 已经弹出的提示是旧语言的，直接收掉；常驻通知重发一遍
    _messenger.currentState?.clearSnackBars();
    unawaited(KeepAlive.instance.refresh());
    setState(() {});
    (context as Element).visitChildren(rebuild);
  }

  @override
  Widget build(BuildContext context) => MaterialApp(
        title: 'RustDev',
        scaffoldMessengerKey: _messenger,
        navigatorKey: SelfUpdate.instance.navigatorKey,
        navigatorObservers: [routeObserver],
        theme: appTheme(),
        locale: Locale(isZh ? 'zh' : 'en'),
        supportedLocales: const [Locale('zh'), Locale('en')],
        localizationsDelegates: GlobalMaterialLocalizations.delegates,
        home: widget.home,
      );
}

/// 启动：已登录就进“我的宿主机”，否则进登录页。网络不通时给出重试。
class BootPage extends StatefulWidget {
  const BootPage({super.key, @visibleForTesting this.env});

  /// 测试注入的环境；正常运行从本机设置加载。
  final AppEnv? env;

  @override
  State<BootPage> createState() => _BootPageState();
}

class _BootPageState extends State<BootPage> {
  AppEnv? _env;
  String? _error;
  /// 错误是“服务地址不安全”：重试没有用，要让用户去改地址。
  bool _insecureAddress = false;

  @override
  void initState() {
    super.initState();
    _start();
  }

  Future<void> _start() async {
    setState(() {
      _error = null;
      _insecureAddress = false;
    });
    await Future<void>.value(); // 不要在 initState 的同一次构建里就改路由
    if (!mounted) return;
    final env = _env ?? widget.env ?? await AppEnv.load();
    _env = env;
    if (!mounted) return;
    if (!env.configured) {
      Navigator.of(context).pushReplacement(MaterialPageRoute(builder: (_) => LoginPage(env: env)));
      return;
    }
    final insecure = env.insecureReason;
    if (insecure != null) {
      // 旧版本留下的明文地址：发布版不会连，但也不能把用户困在这里，要给出修改地址的入口
      setState(() {
        _error = insecure;
        _insecureAddress = true;
      });
      return;
    }
    try {
      await env.ensureDeviceKey();
      final s = await accountStatus(params: env.account);
      if (!mounted) return;
      Navigator.of(context).pushReplacement(MaterialPageRoute(
        builder: (_) => s.loggedIn ? HomePage(env: env) : LoginPage(env: env),
      ));
    } catch (e) {
      if (mounted) setState(() => _error = shortError(e));
    }
  }

  void _editServer() => Navigator.of(context).pushReplacement(MaterialPageRoute(builder: (_) => LoginPage(env: _env!, serverProblem: _error)));

  @override
  Widget build(BuildContext context) => Scaffold(
        body: Center(
          child: _error == null
              ? const CircularProgressIndicator()
              : Padding(
                  padding: const EdgeInsets.all(24),
                  child: Column(mainAxisSize: MainAxisSize.min, children: [
                    const Icon(Icons.cloud_off, size: 40),
                    const SizedBox(height: 12),
                    Text(_error!, textAlign: TextAlign.center),
                    const SizedBox(height: 16),
                    // 明文地址：重试没有用，只给修改入口。其他连不上的原因（地址拼错、公钥不对、服务暂时不可用）：
                    // 重试和修改都给——地址是用户自己填的，就必须能改，不能因为存下了一个连不上的配置就被困在这里
                    if (!_insecureAddress) FilledButton(onPressed: _start, child: Text(tr('重试', 'Retry'))),
                    if (_insecureAddress || (_env?.serverEditable ?? false)) ...[
                      if (!_insecureAddress) const SizedBox(height: 8),
                      _insecureAddress ? FilledButton(onPressed: _editServer, child: Text(tr('修改服务地址', 'Change server address'))) : OutlinedButton(onPressed: _editServer, child: Text(tr('修改服务地址', 'Change server address'))),
                    ],
                  ]),
                ),
        ),
      );
}
