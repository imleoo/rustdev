import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import 'account_page.dart';
import 'app_env.dart';
import 'login_page.dart';
import 'remote_terminal.dart';
import 'screen.dart';
import 'usage_saver.dart';
import 'sessions_page.dart';
import 'src/rust/api/account.dart';
import 'theme.dart';
import 'i18n.dart';

/// 我的宿主机：列出账号下的宿主机，点在线的进入终端；右下角添加新宿主机。
///
/// 账号请求与终端会话共用同一个设备密钥，server 上同一密钥只保留一条连接，所以
/// 进入会话期间暂停自动刷新，回来后再刷新，避免把会话连接顶掉。
class HomePage extends StatefulWidget {
  const HomePage({super.key, required this.env, @visibleForTesting this.saverConnect});
  final AppEnv env;

  /// 屏保连宿主机的方式；测试注入假连接。
  final Future<RemoteTerminal> Function(AccountDevice host)? saverConnect;

  @override
  State<HomePage> createState() => _HomePageState();
}

class _HomePageState extends State<HomePage> with RouteAware {
  List<AccountDevice>? _devices;
  AccountInfo? _account;
  String? _error;
  bool _loading = false;
  bool _inSession = false;
  /// 屏保连着宿主机时不发账号请求：同一设备密钥在服务端只保留一条连接
  bool _saver = false;
  /// 正在连接的宿主机。首次连接要等电脑上确认（最长 60 秒），这段时间界面必须有说明。
  String? _connecting;
  Timer? _timer;

  AppEnv get env => widget.env;

  @override
  void initState() {
    super.initState();
    _refresh();
    _timer = Timer.periodic(const Duration(seconds: 15), (_) {
      if (!_inSession && !_saver && mounted) _refresh(quiet: true);
    });
  }

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    final route = ModalRoute.of(context);
    if (route is PageRoute) routeObserver.subscribe(this, route);
  }

  @override
  void didPush() => followSystemOrientation();

  @override
  void didPopNext() => followSystemOrientation();

  @override
  void didPushNext() => lockPortrait();

  @override
  void dispose() {
    routeObserver.unsubscribe(this);
    lockPortrait();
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
        ..showSnackBar(SnackBar(content: Text(tr('宿主机不在线。请确认它上面的 rd-host 在运行。', 'The host is offline. Make sure rd-host is running on it.'))));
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
      final route = MaterialPageRoute<void>(builder: (_) => SessionsPage(remote: remote!));
      unawaited(Navigator.of(context).push(route));
      // push 的 Future 在 pop 时就完成，会话页还在退场；等它走完再关连接，否则页面上闪一下“已断开”
      await route.completed;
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

  Future<RemoteTerminal> _saverConnect(AccountDevice h) async {
    await env.ensureDeviceKey();
    final remote = RemoteTerminal(params: env.hostParams(h.idHex), keepInBackground: false);
    await remote.connect();
    return remote;
  }

  void _saverClosed() {
    _saver = false;
    // dispose 期间不能 setState，等这一帧过去再刷新
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (mounted && !_inSession) _refresh(quiet: true);
    });
  }

  Future<void> _addHost() async {
    var input = '';
    bool valid(String value) => value.replaceAll(RegExp(r'\D'), '').length == 8;
    final code = await showDialog<String>(
      context: context,
      // 横屏弹出键盘后，滚动区仍可访问输入框。
      builder: (ctx) => StatefulBuilder(
        builder: (_, setDialogState) => AlertDialog(
          scrollable: true,
          title: Text(tr('添加宿主机', 'Add host')),
          content: Column(mainAxisSize: MainAxisSize.min, crossAxisAlignment: CrossAxisAlignment.start, children: [
            Text(tr('输入宿主机窗口里显示的 8 位数字设备码', 'Enter the 8-digit device code shown in the host window'), style: TextStyle(fontSize: 13)),
            const SizedBox(height: 12),
            TextField(
              autofocus: true,
              keyboardType: TextInputType.number,
              textInputAction: TextInputAction.done,
              autocorrect: false,
              enableSuggestions: false,
              style: const TextStyle(fontSize: 24, letterSpacing: 2, fontFeatures: [FontFeature.tabularFigures()]),
              inputFormatters: [_DeviceCodeFormatter()],
              decoration: InputDecoration(labelText: tr('设备码', 'Device code'), hintText: '1234 5678', border: OutlineInputBorder()),
              onChanged: (value) => setDialogState(() => input = value),
              onSubmitted: (value) {
                if (valid(value)) Navigator.of(ctx).pop(value);
              },
            ),
          ]),
          actions: [
            TextButton(onPressed: () => Navigator.of(ctx).pop(), child: Text(tr('取消', 'Cancel'))),
            FilledButton(onPressed: valid(input) ? () => Navigator.of(ctx).pop(input) : null, child: Text(tr('添加', 'Add'))),
          ],
        ),
      ),
    );
    if (!mounted || code == null || code.trim().isEmpty) return;
    setState(() => _loading = true);
    try {
      final d = await accountClaimHost(params: env.account, code: code.trim());
      if (mounted) {
        ScaffoldMessenger.of(context)
          ..hideCurrentSnackBar()
          ..showSnackBar(SnackBar(content: Text(tr('已添加宿主机“${d.name}”', 'Added host “${d.name}”'))));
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

  Widget _hostCard(AccountDevice h) => Card(
        child: Opacity(
          opacity: h.online ? 1.0 : 0.65,
          child: ListTile(
            leading: IconTile(h.online ? Icons.computer : Icons.computer_outlined, h.online ? AppColors.success : AppColors.muted),
            title: Text(h.name),
            subtitle: Text(
                _connecting == h.idHex ? tr('正在连接…', 'Connecting…') : '${h.online ? tr('在线', 'Online') : tr('离线', 'Offline')}  ·  ${tr('指纹', 'Fingerprint')} ${h.fingerprint}',
                style: const TextStyle(fontSize: 12)),
            trailing: _connecting == h.idHex
                ? const SizedBox.square(dimension: 20, child: CircularProgressIndicator(strokeWidth: 2))
                : (h.online ? const Icon(Icons.chevron_right) : null),
            onTap: () => _open(h),
          ),
        ),
      );

  @override
  Widget build(BuildContext context) {
    final hosts = (_devices ?? const <AccountDevice>[]).where((d) => d.isHost).toList();
    // 只有这一页在最上层且列表拿到之后才进屏保；对话框开着时不打断输入
    if (MediaQuery.orientationOf(context) == Orientation.landscape &&
        _devices != null &&
        !_inSession &&
        (ModalRoute.of(context)?.isCurrent ?? true)) {
      _saver = true;
      return UsageSaver(
        hosts: [for (final h in hosts) if (h.online) h],
        connect: widget.saverConnect ?? _saverConnect,
        onClosed: _saverClosed,
      );
    }
    return Scaffold(
      appBar: AppBar(
        title: Text(tr('我的宿主机', 'My hosts')),
        actions: [
          IconButton(onPressed: _loading ? null : () => _refresh(), icon: const Icon(Icons.refresh), tooltip: tr('刷新', 'Refresh')),
          IconButton(onPressed: _openAccount, icon: const Icon(Icons.account_circle_outlined), tooltip: _account?.contact ?? tr('账号', 'Account')),
        ],
      ),
      floatingActionButton: FloatingActionButton.extended(onPressed: _addHost, icon: const Icon(Icons.add), label: Text(tr('添加宿主机', 'Add host'))),
      body: RefreshIndicator(
        onRefresh: () => _refresh(),
        child: ListView(
          padding: const EdgeInsets.fromLTRB(12, 12, 12, 96),
          children: [
            if (_loading && _devices == null) const Padding(padding: EdgeInsets.all(32), child: Center(child: CircularProgressIndicator())),
            if (_error != null)
              Card(
                color: Theme.of(context).colorScheme.errorContainer,
                child: ListTile(
                  leading: const Icon(Icons.error_outline),
                  title: Text(_error!),
                  subtitle: Text(tr('下拉或点右侧重试', 'Pull down or tap Retry')),
                  trailing: TextButton(onPressed: _loading ? null : () => _refresh(), child: Text(tr('重试', 'Retry'))),
                ),
              ),
            if (_devices != null && hosts.isEmpty)
              Padding(
                padding: EdgeInsets.all(24),
                child: Text(tr('还没有宿主机。\n\n打开要被控制电脑上的 RustDev 宿主机程序，窗口里会显示一个 8 位数字设备码；点右下角“添加宿主机”输入即可。', 'No hosts yet.\n\nOpen RustDev Host on the computer you want to control. Its window shows an 8-digit device code; tap “Add host” below and enter it.')),
              ),
            for (final h in hosts)
              if (h.online) _hostCard(h),
            if (hosts.any((h) => !h.online))
              ExpansionTile(
                title: Text(tr('离线 (${hosts.where((h) => !h.online).length})', 'Offline (${hosts.where((h) => !h.online).length})')),
                shape: const Border(),
                tilePadding: const EdgeInsets.symmetric(horizontal: 4),
                childrenPadding: EdgeInsets.zero,
                children: [
                  for (final h in hosts)
                    if (!h.online) _hostCard(h),
                ],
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
