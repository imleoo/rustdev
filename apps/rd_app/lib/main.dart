import 'dart:async';

import 'package:flutter/material.dart';

import 'app_env.dart';
import 'home_page.dart';
import 'licenses.dart';
import 'login_page.dart';
import 'notify.dart';
import 'remote_terminal.dart';
import 'self_update.dart';
import 'src/rust/api/account.dart';
import 'src/rust/frb_generated.dart';

Future<void> main() async {
  WidgetsFlutterBinding.ensureInitialized();
  await RustLib.init();
  registerRustLicenses();
  // 本地通知（推送第 0 步）：先初始化渠道；权限弹窗要等用户点选，放到界面出来之后再请求
  await Notifier.instance.init();
  runApp(const RustDevApp());
  unawaited(Notifier.instance.requestPermission());
  // 启动时查一次更新，之后回到前台时再查（引擎常驻时应用可能几天不重启）
  AppLifecycleListener(onResume: () => unawaited(SelfUpdate.instance.checkInBackground()));
  unawaited(SelfUpdate.instance.checkInBackground());
}

class RustDevApp extends StatelessWidget {
  const RustDevApp({super.key});

  @override
  Widget build(BuildContext context) => MaterialApp(
        title: 'RustDev',
        navigatorKey: SelfUpdate.instance.navigatorKey,
        theme: ThemeData(colorSchemeSeed: Colors.indigo, brightness: Brightness.dark, useMaterial3: true),
        home: const BootPage(),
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
                    if (!_insecureAddress) FilledButton(onPressed: _start, child: const Text('重试')),
                    if (_insecureAddress || (_env?.serverEditable ?? false)) ...[
                      if (!_insecureAddress) const SizedBox(height: 8),
                      _insecureAddress ? FilledButton(onPressed: _editServer, child: const Text('修改服务地址')) : OutlinedButton(onPressed: _editServer, child: const Text('修改服务地址')),
                    ],
                  ]),
                ),
        ),
      );
}
