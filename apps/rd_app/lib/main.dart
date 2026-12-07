import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import 'app_env.dart';
import 'home_page.dart';
import 'login_page.dart';
import 'remote_terminal.dart';
import 'src/rust/api/account.dart';
import 'src/rust/api/client.dart';
import 'src/rust/frb_generated.dart';

Future<void> main() async {
  WidgetsFlutterBinding.ensureInitialized();
  await RustLib.init();
  runApp(const RustDevApp());
}

class RustDevApp extends StatelessWidget {
  const RustDevApp({super.key});

  @override
  Widget build(BuildContext context) => MaterialApp(
        title: 'RustDev',
        theme: ThemeData(colorSchemeSeed: Colors.indigo, brightness: Brightness.dark, useMaterial3: true),
        home: const BootPage(),
      );
}

/// 启动：已登录就进“我的宿主机”，否则进登录页。网络不通时给出重试。
class BootPage extends StatefulWidget {
  const BootPage({super.key});

  @override
  State<BootPage> createState() => _BootPageState();
}

class _BootPageState extends State<BootPage> {
  AppEnv? _env;
  String? _error;

  @override
  void initState() {
    super.initState();
    _start();
  }

  Future<void> _start() async {
    setState(() => _error = null);
    final env = _env ?? await AppEnv.load();
    _env = env;
    if (!mounted) return;
    if (!env.configured) {
      Navigator.of(context).pushReplacement(MaterialPageRoute(builder: (_) => LoginPage(env: env)));
      return;
    }
    try {
      loadOrCreateIdentity(keyPath: env.keyPath);
      final s = await accountStatus(params: env.account);
      if (!mounted) return;
      Navigator.of(context).pushReplacement(MaterialPageRoute(
        builder: (_) => s.loggedIn ? HomePage(env: env) : LoginPage(env: env),
      ));
    } catch (e) {
      if (mounted) setState(() => _error = shortError(e));
    }
  }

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
                    FilledButton(onPressed: _start, child: const Text('重试')),
                  ]),
                ),
        ),
      );
}
