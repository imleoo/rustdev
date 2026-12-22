import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import 'account_page.dart';
import 'app_env.dart';
import 'login_page.dart';
import 'remote_terminal.dart';
import 'sessions_page.dart';
import 'src/rust/api/account.dart';

/// 我的宿主机：列出账号下的宿主机，点在线的进入终端；右下角添加新宿主机。
///
/// 账号请求与终端会话共用同一个设备密钥，server 上同一密钥只保留一条连接，所以
/// 进入会话期间暂停自动刷新，回来后再刷新，避免把会话连接顶掉。
class HomePage extends StatefulWidget {
  const HomePage({super.key, required this.env});
  final AppEnv env;

  @override
  State<HomePage> createState() => _HomePageState();
}

class _HomePageState extends State<HomePage> {
  List<AccountDevice>? _devices;
  AccountInfo? _account;
  String? _error;
  bool _loading = false;
  bool _inSession = false;
  /// 正在连接的宿主机。首次连接要等电脑上确认（最长 60 秒），这段时间界面必须有说明。
  String? _connecting;
  Timer? _timer;

  AppEnv get env => widget.env;

  @override
  void initState() {
    super.initState();
    _refresh();
    _timer = Timer.periodic(const Duration(seconds: 15), (_) {
      if (!_inSession && mounted) _refresh(quiet: true);
    });
  }

  @override
  void dispose() {
    _timer?.cancel();
    super.dispose();
  }

  Future<void> _refresh({bool quiet = false}) async {
    if (_loading) return;
    if (!quiet) setState(() => _loading = true);
    try {
      await env.ensureDeviceKey();
      final s = await accountStatus(params: env.account);
      if (!s.loggedIn) {
        _toLogin();
        return;
      }
      final d = await accountDevices(params: env.account);
      if (mounted) {
        setState(() {
          _account = s.account;
          _devices = d;
          _error = null;
        });
      }
    } catch (e) {
      if (mounted) setState(() => _error = shortError(e));
    } finally {
      if (mounted && !quiet) setState(() => _loading = false);
      _loading = false;
    }
  }

  void _toLogin() {
    if (!mounted) return;
    Navigator.of(context).pushAndRemoveUntil(
      MaterialPageRoute(builder: (_) => LoginPage(env: env)),
      (_) => false,
    );
  }

  Future<void> _open(AccountDevice h) async {
    // 等确认的时候再点一次会另起一条连接
    if (_inSession) return;
    if (!h.online) {
      ScaffoldMessenger.of(context)
        ..hideCurrentSnackBar()
        ..showSnackBar(const SnackBar(content: Text('宿主机不在线。请确认它上面的 rd-host 在运行。')));
      return;
    }
    setState(() {
      _inSession = true;
      _connecting = h.idHex;
    });
    RemoteTerminal? remote;
    try {
      await env.ensureDeviceKey();
      remote = RemoteTerminal(params: env.hostParams(h.idHex));
      await remote.connect();
      if (!mounted) return;
      setState(() => _connecting = null);
      await Navigator.of(context).push(MaterialPageRoute(builder: (_) => SessionsPage(remote: remote!)));
    } catch (e) {
      if (mounted) {
        ScaffoldMessenger.of(context)
          ..hideCurrentSnackBar()
          ..showSnackBar(SnackBar(content: Text(shortError(e))));
      }
    } finally {
      remote?.close();
      if (mounted) {
        setState(() {
          _inSession = false;
          _connecting = null;
        });
      }
    }
    _refresh();
  }

  Future<void> _addHost() async {
    final ctl = TextEditingController();
    final code = await showDialog<String>(
      context: context,
      // scrollable：横屏弹出软键盘后可用高度很小，内容区不滚动就会被压成零高度、输入框消失
      builder: (ctx) => AlertDialog(
        scrollable: true,
        title: const Text('添加宿主机'),
        content: Column(mainAxisSize: MainAxisSize.min, crossAxisAlignment: CrossAxisAlignment.start, children: [
          const Text('输入宿主机窗口里显示的 8 位数字设备码', style: TextStyle(fontSize: 13)),
          const SizedBox(height: 12),
          TextField(
            controller: ctl,
            autofocus: true,
            // 设备码是 8 位纯数字：数字键盘，输入时自动分成 4 位一组
            keyboardType: TextInputType.number,
            autocorrect: false,
            enableSuggestions: false,
            style: const TextStyle(fontSize: 24, letterSpacing: 2, fontFeatures: [FontFeature.tabularFigures()]),
            inputFormatters: [_DeviceCodeFormatter()],
            decoration: const InputDecoration(labelText: '设备码', hintText: '1234 5678', border: OutlineInputBorder()),
            onSubmitted: (v) => Navigator.of(ctx).pop(v),
          ),
        ]),
        actions: [
          TextButton(onPressed: () => Navigator.of(ctx).pop(), child: const Text('取消')),
          FilledButton(onPressed: () => Navigator.of(ctx).pop(ctl.text), child: const Text('添加')),
        ],
      ),
    );
    if (code == null || code.trim().isEmpty) return;
    setState(() => _loading = true);
    try {
      final d = await accountClaimHost(params: env.account, code: code.trim());
      if (mounted) {
        ScaffoldMessenger.of(context)
          ..hideCurrentSnackBar()
          ..showSnackBar(SnackBar(content: Text('已添加宿主机“${d.name}”')));
      }
    } catch (e) {
      if (mounted) {
        ScaffoldMessenger.of(context)
          ..hideCurrentSnackBar()
          ..showSnackBar(SnackBar(content: Text(shortError(e))));
      }
    } finally {
      _loading = false;
      if (mounted) setState(() {});
    }
    _refresh();
  }

  Future<void> _openAccount() async {
    setState(() => _inSession = true); // 账号页自己管理请求，暂停这里的自动刷新
    final out = await Navigator.of(context).push<bool>(MaterialPageRoute(builder: (_) => AccountPage(env: env)));
    if (!mounted) return;
    setState(() => _inSession = false);
    if (out == true) {
      _toLogin();
    } else {
      _refresh();
    }
  }

  @override
  Widget build(BuildContext context) {
    final hosts = (_devices ?? const <AccountDevice>[]).where((d) => d.isHost).toList();
    return Scaffold(
      appBar: AppBar(
        title: const Text('我的宿主机'),
        actions: [
          IconButton(onPressed: _loading ? null : () => _refresh(), icon: const Icon(Icons.refresh), tooltip: '刷新'),
          IconButton(onPressed: _openAccount, icon: const Icon(Icons.account_circle_outlined), tooltip: _account?.contact ?? '账号'),
        ],
      ),
      floatingActionButton: FloatingActionButton.extended(onPressed: _addHost, icon: const Icon(Icons.add), label: const Text('添加宿主机')),
      body: RefreshIndicator(
        onRefresh: () => _refresh(),
        child: ListView(
          padding: const EdgeInsets.fromLTRB(12, 12, 12, 96),
          children: [
            if (_loading && _devices == null) const Padding(padding: EdgeInsets.all(32), child: Center(child: CircularProgressIndicator())),
            if (_error != null)
              Card(
                color: Theme.of(context).colorScheme.errorContainer,
                child: ListTile(leading: const Icon(Icons.error_outline), title: Text(_error!), subtitle: const Text('下拉或点右上角刷新重试')),
              ),
            if (_devices != null && hosts.isEmpty)
              const Padding(
                padding: EdgeInsets.all(24),
                child: Text('还没有宿主机。\n\n打开要被控制电脑上的 RustDev 宿主机程序，窗口里会显示一个 8 位数字设备码；点右下角“添加宿主机”输入即可。'),
              ),
            for (final h in hosts)
              Card(
                child: ListTile(
                  leading: Icon(h.online ? Icons.computer : Icons.computer_outlined, color: h.online ? Colors.greenAccent : null),
                  title: Text(h.name),
                  subtitle: Text(
                      _connecting == h.idHex ? '正在连接… 首次连接需要在电脑上点“允许”' : '${h.online ? '在线' : '离线'}  ·  指纹 ${h.fingerprint}',
                      style: const TextStyle(fontSize: 12)),
                  trailing: _connecting == h.idHex
                      ? const SizedBox.square(dimension: 20, child: CircularProgressIndicator(strokeWidth: 2))
                      : const Icon(Icons.chevron_right),
                  onTap: () => _open(h),
                ),
              ),
          ],
        ),
      ),
    );
  }
}

/// 设备码输入：只留数字，最多 8 位，第 4 位后自动加一个空格（1234 5678）。
class _DeviceCodeFormatter extends TextInputFormatter {
  @override
  TextEditingValue formatEditUpdate(TextEditingValue oldValue, TextEditingValue newValue) {
    final digits = newValue.text.replaceAll(RegExp(r'[^0-9]'), '');
    final d = digits.length > 8 ? digits.substring(0, 8) : digits;
    final text = d.length > 4 ? '${d.substring(0, 4)} ${d.substring(4)}' : d;
    return TextEditingValue(text: text, selection: TextSelection.collapsed(offset: text.length));
  }
}
