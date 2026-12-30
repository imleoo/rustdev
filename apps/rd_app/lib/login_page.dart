import 'dart:async';

import 'package:flutter/material.dart';

import 'app_env.dart';
import 'home_page.dart';
import 'remote_terminal.dart' show shortError;
import 'src/rust/api/account.dart';
import 'i18n.dart';
import 'language_dialog.dart';

/// 邮箱 + 验证码登录；新邮箱自动注册。
class LoginPage extends StatefulWidget {
  const LoginPage({super.key, required this.env, this.serverProblem});
  final AppEnv env;

  /// 从启动页带来的服务地址问题（发布版遇到明文地址）：显示出来，并把“高级”里的地址栏展开，方便直接改。
  final String? serverProblem;

  @override
  State<LoginPage> createState() => _LoginPageState();
}

class _LoginPageState extends State<LoginPage> {
  final _target = TextEditingController();
  final _code = TextEditingController();
  final _server = TextEditingController();
  final _pin = TextEditingController();
  bool _codeSent = false;
  bool _busy = false;
  String? _error;
  int _wait = 0;
  Timer? _timer;

  AppEnv get env => widget.env;

  @override
  void initState() {
    super.initState();
    _server.text = env.server;
    _pin.text = env.pin;
  }

  @override
  void dispose() {
    _timer?.cancel();
    _target.dispose();
    _code.dispose();
    _server.dispose();
    _pin.dispose();
    super.dispose();
  }

  /// 先按用户填的地址与公钥试一下：只改内存里的配置，**连接成功之后才写进本机设置**，
  /// 失败就还原。拼错的地址、错误的公钥不会被存下来——否则重启之后只会反复连不上，没有机会再改。
  Future<T> _tryServer<T>(Future<T> Function() connect) async {
    final (oldServer, oldPin) = (env.server, env.pin);
    env.server = _server.text.trim();
    env.pin = _pin.text.trim();
    try {
      final r = await connect();
      await env.save();
      return r;
    } catch (_) {
      env.server = oldServer;
      env.pin = oldPin;
      rethrow;
    }
  }

  void _startCountdown(int secs) {
    _timer?.cancel();
    setState(() => _wait = secs);
    _timer = Timer.periodic(const Duration(seconds: 1), (t) {
      if (!mounted) return t.cancel();
      setState(() => _wait = _wait > 0 ? _wait - 1 : 0);
      if (_wait == 0) t.cancel();
    });
  }

  Future<void> _sendCode() async {
    setState(() {
      _busy = true;
      _error = null;
    });
    try {
      final secs = await _tryServer(() async {
        await env.ensureDeviceKey();
        return accountSendCode(params: env.account, target: _target.text.trim());
      });
      if (!mounted) return;
      setState(() => _codeSent = true);
      _startCountdown(secs);
    } catch (e) {
      if (mounted) setState(() => _error = shortError(e));
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  Future<void> _login() async {
    setState(() {
      _busy = true;
      _error = null;
    });
    try {
      final name = env.deviceName.trim().isEmpty ? tr('Android 设备', 'Android device') : env.deviceName.trim();
      await env.ensureDeviceKey();
      await accountVerify(params: env.account, target: _target.text.trim(), code: _code.text.trim(), deviceName: name);
      if (!mounted) return;
      Navigator.of(context).pushReplacement(MaterialPageRoute(builder: (_) => HomePage(env: env)));
    } catch (e) {
      if (mounted) setState(() => _error = shortError(e));
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final canSend = !_busy && _target.text.trim().contains('@') && _server.text.trim().isNotEmpty;
    return Scaffold(
      appBar: AppBar(
        title: Text(tr('登录 RustDev', 'Sign in to RustDev')),
        actions: [
          IconButton(
            tooltip: '语言 / Language',
            icon: const Icon(Icons.language),
            onPressed: () async {
              final before = isZh;
              await showLanguageDialog(context);
              if (mounted && before != isZh) setState(() => _error = null);
            },
          ),
        ],
      ),
      body: ListView(
        padding: const EdgeInsets.all(20),
        children: [
          Text(tr('用邮箱登录', 'Sign in with email'), style: TextStyle(fontSize: 18, fontWeight: FontWeight.bold)),
          const SizedBox(height: 4),
          Text(tr('第一次登录会自动创建账号。', 'An account is created on first sign-in.'), style: TextStyle(fontSize: 12)),
          const SizedBox(height: 16),
          TextField(
            controller: _target,
            enabled: !_busy,
            keyboardType: TextInputType.emailAddress,
            textInputAction: TextInputAction.next,
            autocorrect: false,
            enableSuggestions: false, // 避免中文输入法把邮箱字母攒进候选条
            decoration: InputDecoration(labelText: tr('邮箱', 'Email'), border: OutlineInputBorder()),
            onChanged: (_) => setState(() {}),
          ),
          const SizedBox(height: 12),
          if (_codeSent)
            TextField(
              controller: _code,
              enabled: !_busy,
              autofocus: true,
              keyboardType: TextInputType.number,
              autofillHints: const [AutofillHints.oneTimeCode],
              maxLength: 6,
              decoration: InputDecoration(labelText: tr('6 位验证码', '6-digit code'), border: OutlineInputBorder(), counterText: ''),
              onChanged: (_) => setState(() {}),
              onSubmitted: (_) => _code.text.trim().length == 6 ? _login() : null,
            ),
          const SizedBox(height: 12),
          Row(children: [
            Expanded(
              child: _codeSent
                  ? FilledButton(onPressed: !_busy && _code.text.trim().length == 6 ? _login : null, child: Text(tr('登录', 'Sign in')))
                  : FilledButton(onPressed: canSend ? _sendCode : null, child: Text(tr('获取验证码', 'Get code'))),
            ),
            if (_codeSent) ...[
              const SizedBox(width: 12),
              OutlinedButton(onPressed: !_busy && _wait == 0 ? _sendCode : null, child: Text(_wait > 0 ? tr('重新发送（$_wait）', 'Resend ($_wait)') : tr('重新发送', 'Resend'))),
            ],
          ]),
          if (_busy) const Padding(padding: EdgeInsets.only(top: 12), child: LinearProgressIndicator()),
          if (_error != null) Padding(padding: const EdgeInsets.only(top: 12), child: Text(_error!, style: TextStyle(color: Theme.of(context).colorScheme.error))),
          const SizedBox(height: 24),
          if (widget.serverProblem != null)
            Padding(padding: const EdgeInsets.only(bottom: 8), child: Text(widget.env.insecureReason != null ? tr('${widget.env.insecureReason}\n请把服务地址改成 wss:// 开头的地址。', '${widget.env.insecureReason}\nChange the server address to one that starts with wss://.') : tr('${widget.serverProblem}\n检查下面的服务地址和公钥是否正确。', '${widget.serverProblem}\nCheck that the server address and public key below are correct.'), style: TextStyle(color: Theme.of(context).colorScheme.error))),
          ExpansionTile(
            initiallyExpanded: widget.serverProblem != null,
            title: Text(tr('高级', 'Advanced')),
            tilePadding: EdgeInsets.zero,
            children: [
              TextField(controller: _server, enabled: !_busy, decoration: InputDecoration(labelText: tr('服务地址（wss://…/ws）', 'Server address (wss://…/ws)')), keyboardType: TextInputType.url, onChanged: (_) => setState(() {})),
              TextField(controller: _pin, enabled: !_busy, decoration: InputDecoration(labelText: tr('服务公钥（可选，用于钉扎）', 'Server public key (optional, for pinning)'))),
            ],
          ),
        ],
      ),
    );
  }
}
