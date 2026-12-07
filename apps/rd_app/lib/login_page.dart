import 'dart:async';

import 'package:flutter/material.dart';

import 'app_env.dart';
import 'home_page.dart';
import 'remote_terminal.dart' show shortError;
import 'src/rust/api/account.dart';

/// 手机号或邮箱 + 验证码登录；新号码自动注册。
class LoginPage extends StatefulWidget {
  const LoginPage({super.key, required this.env, this.legacyEntry});
  final AppEnv env;

  /// 旧的“粘贴配对链接”入口（高级）。
  final VoidCallback? legacyEntry;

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
    super.dispose();
  }

  Future<void> _applyServer() async {
    env.server = _server.text.trim();
    env.pin = _pin.text.trim();
    await env.save();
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
      await _applyServer();
      final secs = await accountSendCode(params: env.account, target: _target.text.trim());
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
      final name = env.deviceName.trim().isEmpty ? 'Android 设备' : env.deviceName.trim();
      await accountVerify(params: env.account, target: _target.text.trim(), code: _code.text.trim(), deviceName: name);
      if (!mounted) return;
      Navigator.of(context).pushReplacement(MaterialPageRoute(builder: (_) => HomePage(env: env, legacyEntry: widget.legacyEntry)));
    } catch (e) {
      if (mounted) setState(() => _error = shortError(e));
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final canSend = !_busy && _target.text.trim().isNotEmpty && _server.text.trim().isNotEmpty;
    return Scaffold(
      appBar: AppBar(title: const Text('登录 RustDev')),
      body: ListView(
        padding: const EdgeInsets.all(20),
        children: [
          const Text('用手机号或邮箱登录', style: TextStyle(fontSize: 18, fontWeight: FontWeight.bold)),
          const SizedBox(height: 4),
          const Text('第一次登录会自动创建账号。手机号请带国家码，例如 +8613800138000、+15035550142。', style: TextStyle(fontSize: 12)),
          const SizedBox(height: 16),
          TextField(
            controller: _target,
            enabled: !_busy,
            keyboardType: TextInputType.emailAddress,
            autocorrect: false,
            enableSuggestions: false, // 避免中文输入法把邮箱字母攒进候选条
            decoration: const InputDecoration(labelText: '手机号或邮箱', border: OutlineInputBorder()),
            onChanged: (_) => setState(() {}),
          ),
          const SizedBox(height: 12),
          if (_codeSent)
            TextField(
              controller: _code,
              enabled: !_busy,
              keyboardType: TextInputType.number,
              maxLength: 6,
              decoration: const InputDecoration(labelText: '6 位验证码', border: OutlineInputBorder(), counterText: ''),
              onChanged: (_) => setState(() {}),
              onSubmitted: (_) => _code.text.trim().length == 6 ? _login() : null,
            ),
          const SizedBox(height: 12),
          Row(children: [
            Expanded(
              child: _codeSent
                  ? FilledButton(onPressed: !_busy && _code.text.trim().length == 6 ? _login : null, child: const Text('登录'))
                  : FilledButton(onPressed: canSend ? _sendCode : null, child: const Text('获取验证码')),
            ),
            if (_codeSent) ...[
              const SizedBox(width: 12),
              OutlinedButton(onPressed: !_busy && _wait == 0 ? _sendCode : null, child: Text(_wait > 0 ? '重新发送（$_wait）' : '重新发送')),
            ],
          ]),
          if (_busy) const Padding(padding: EdgeInsets.only(top: 12), child: LinearProgressIndicator()),
          if (_error != null) Padding(padding: const EdgeInsets.only(top: 12), child: Text(_error!, style: TextStyle(color: Theme.of(context).colorScheme.error))),
          const SizedBox(height: 24),
          ExpansionTile(
            title: const Text('高级'),
            tilePadding: EdgeInsets.zero,
            children: [
              TextField(controller: _server, decoration: const InputDecoration(labelText: '服务地址（wss://…/ws）'), keyboardType: TextInputType.url, onChanged: (_) => setState(() {})),
              TextField(controller: _pin, decoration: const InputDecoration(labelText: '服务公钥（可选，用于钉扎）')),
              if (widget.legacyEntry != null) Align(alignment: Alignment.centerLeft, child: TextButton(onPressed: widget.legacyEntry, child: const Text('改用配对链接连接（旧方式）'))),
            ],
          ),
        ],
      ),
    );
  }
}
