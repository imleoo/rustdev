import 'package:flutter/material.dart';

import 'app_env.dart';
import 'remote_terminal.dart' show shortError;
import 'src/rust/api/account.dart';
import 'self_update.dart';
import 'update_check.dart';

/// 账号与设备：查看登录标识、设备指纹，重命名或移除设备，退出登录，注销账号。
/// 退出或注销成功时以 `true` 返回上一页。
class AccountPage extends StatefulWidget {
  const AccountPage({super.key, required this.env});
  final AppEnv env;

  @override
  State<AccountPage> createState() => _AccountPageState();
}

class _AccountPageState extends State<AccountPage> {
  String? _serverKey;
  AccountInfo? _account;
  List<AccountDevice> _devices = const [];
  String? _error;
  bool _busy = false;

  AppEnv get env => widget.env;

  @override
  void initState() {
    super.initState();
    _load();
  }

  void _snack(String m) => ScaffoldMessenger.of(context)
    ..hideCurrentSnackBar()
    ..showSnackBar(SnackBar(content: Text(m)));

  Future<void> _load() async {
    setState(() => _busy = true);
    try {
      await env.ensureDeviceKey();
      final s = await accountStatus(params: env.account);
      // 只是展示用：读不到不影响设备列表
      final key = await relayServerKey(params: env.account).then<String?>((k) => k).catchError((Object _) => null);
      final d = s.loggedIn ? await accountDevices(params: env.account) : <AccountDevice>[];
      if (mounted) {
        setState(() {
          _account = s.account;
          _devices = d;
          _serverKey = key;
          _error = null;
        });
      }
    } catch (e) {
      if (mounted) setState(() => _error = shortError(e));
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  Future<bool> _confirm(String title, String body, String ok, {bool destructive = false}) async =>
      await showDialog<bool>(
        context: context,
        builder: (ctx) => AlertDialog(
          scrollable: true,
          title: Text(title),
          content: Text(body),
          actions: [
            TextButton(onPressed: () => Navigator.of(ctx).pop(false), child: const Text('取消')),
            FilledButton(
              style: destructive
                  ? FilledButton.styleFrom(
                      backgroundColor: Theme.of(ctx).colorScheme.error,
                      foregroundColor: Theme.of(ctx).colorScheme.onError,
                    )
                  : null,
              onPressed: () => Navigator.of(ctx).pop(true),
              child: Text(ok),
            ),
          ],
        ),
      ) ??
      false;

  Future<void> _run(Future<void> Function() f, {bool leave = false}) async {
    setState(() => _busy = true);
    try {
      await f();
      if (leave && mounted) {
        Navigator.of(context).pop(true);
        return;
      }
      await _load();
    } catch (e) {
      if (mounted) _snack(shortError(e));
      if (mounted) setState(() => _busy = false);
    }
  }

  Future<void> _rename(AccountDevice d) async {
    var input = d.name;
    final name = await showDialog<String>(
      context: context,
      builder: (ctx) => AlertDialog(
        scrollable: true,
        title: const Text('重命名设备'),
        content: TextFormField(
          initialValue: d.name,
          onChanged: (value) => input = value,
          autofocus: true,
          maxLength: 64,
          textInputAction: TextInputAction.done,
          onFieldSubmitted: (v) => Navigator.of(ctx).pop(v),
        ),
        actions: [
          TextButton(onPressed: () => Navigator.of(ctx).pop(), child: const Text('取消')),
          FilledButton(onPressed: () => Navigator.of(ctx).pop(input), child: const Text('保存')),
        ],
      ),
    );
    if (!mounted || name == null || name.trim().isEmpty) return;
    await _run(() => accountRenameDevice(params: env.account, idHex: d.idHex, name: name.trim()));
  }

  Future<void> _remove(AccountDevice d) async {
    final ok = await _confirm('移除设备', '移除“${d.name}”后，它会立刻断开，需要重新登录或重新添加才能再用。', '移除', destructive: true);
    if (ok) await _run(() => accountRemoveDevice(params: env.account, idHex: d.idHex));
  }

  Future<void> _checkSelfUpdate() async {
    try {
      final update = await SelfUpdate.instance.fetch();
      if (!mounted) return;
      if (update == null) {
        _snack('已是最新版本（$appVersion）');
      } else {
        await SelfUpdate.instance.prompt(update);
      }
    } catch (e) {
      if (mounted) _snack('检查新版本失败：${shortError(e)}');
    }
  }

  /// 检查新版本。带更新公钥的构建走在线更新；其余读 GitHub Release 的最新 tag，只提示。
  /// 请求会暴露 IP 给 GitHub。
  Future<void> _checkUpdate() async {
    setState(() => _busy = true);
    try {
      if (SelfUpdate.instance.enabled) {
        await _checkSelfUpdate();
        return;
      }
      final result = await checkLatestRelease();
      if (!mounted) return;
      switch (result) {
        case UpdateCheckUpToDate():
          _snack('已是最新版本（$appVersion）');
        case UpdateCheckAvailable(:final tag, :final url):
          showDialog<void>(
            context: context,
            builder: (ctx) => AlertDialog(
              title: const Text('有新版本'),
              content: Text('最新版本是 $tag（当前 $appVersion）。\n下载地址：$url\n\n请手动下载更新；本应用不会自动安装。'),
              actions: [
                FilledButton(onPressed: () => Navigator.of(ctx).pop(), child: const Text('知道了')),
              ],
            ),
          );
        case UpdateCheckFailed(:final message):
          _snack('检查新版本失败：$message');
      }
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    return Scaffold(
      appBar: AppBar(title: const Text('账号与设备')),
      body: ListView(
        padding: const EdgeInsets.all(12),
        children: [
          if (_busy) const LinearProgressIndicator(),
          if (_error != null) Padding(padding: const EdgeInsets.all(8), child: Text(_error!, style: TextStyle(color: Theme.of(context).colorScheme.error))),
          Card(
            child: ListTile(
              leading: const Icon(Icons.account_circle),
              title: Text(_account?.contact ?? '—'),
              subtitle: const Text('当前登录的账号'),
            ),
          ),
          const Padding(
            padding: EdgeInsets.fromLTRB(4, 12, 4, 4),
            child: Text('设备', style: TextStyle(fontWeight: FontWeight.bold)),
          ),
          for (final d in _devices)
            Card(
              child: ListTile(
                leading: Icon(d.isHost ? Icons.computer : Icons.smartphone),
                title: Text('${d.name}${d.isSelf ? '（本机）' : ''}'),
                subtitle: Text('${d.isHost ? '宿主机' : '手机'}  ·  ${d.online ? '在线' : '离线'}\n指纹 ${d.fingerprint}', style: const TextStyle(fontSize: 12)),
                isThreeLine: true,
                trailing: PopupMenuButton<String>(
                  tooltip: '更多操作',
                  onSelected: (v) => v == 'rename' ? _rename(d) : _remove(d),
                  itemBuilder: (ctx) => [
                    const PopupMenuItem(value: 'rename', child: Text('重命名')),
                    if (!d.isSelf)
                      PopupMenuItem(
                        value: 'remove',
                        child: Text('移除', style: TextStyle(color: Theme.of(ctx).colorScheme.error)),
                      ),
                  ],
                ),
              ),
            ),
          const Padding(
            padding: EdgeInsets.all(8),
            child: Text(
              '指纹是设备公钥的摘要，可以和宿主机日志里的指纹核对。账号模式下，哪些设备属于同一账号由 server 的账号目录决定。',
              style: TextStyle(fontSize: 12),
            ),
          ),
          if (_serverKey != null)
            Card(
              child: ListTile(
                leading: const Icon(Icons.dns_outlined),
                title: Text(env.pin.trim().isEmpty ? '中继公钥（未固定）' : '中继公钥（与固定值一致）'),
                subtitle: SelectableText(_serverKey!, style: const TextStyle(fontSize: 12)),
              ),
            ),
          const Divider(height: 32),
          OutlinedButton.icon(
            onPressed: _busy ? null : _checkUpdate,
            icon: const Icon(Icons.system_update_alt),
            label: Text('检查新版本（当前 $appVersion）'),
          ),
          const SizedBox(height: 12),
          OutlinedButton.icon(
            onPressed: () => showLicensePage(
              context: context,
              applicationName: 'RustDev',
              applicationLegalese: 'Apache-2.0',
            ),
            icon: const Icon(Icons.description_outlined),
            label: const Text('开源许可'),
          ),
          const SizedBox(height: 12),
          OutlinedButton.icon(
            onPressed: _busy
                ? null
                : () async {
                    if (await _confirm('退出登录', '退出后本设备不再属于这个账号，需要重新用验证码登录。宿主机上的会话不受影响。', '退出')) {
                      await _run(() => accountLogout(params: env.account), leave: true);
                    }
                  },
            icon: const Icon(Icons.logout),
            label: const Text('退出登录'),
          ),
          const SizedBox(height: 12),
          OutlinedButton.icon(
            style: OutlinedButton.styleFrom(foregroundColor: Theme.of(context).colorScheme.error),
            onPressed: _busy
                ? null
                : () async {
                    if (await _confirm('注销账号', '将永久删除这个账号和它名下的全部设备登记，不可恢复。宿主机上正在运行的会话不会被删除，但这些设备都将无法再通过账号连接。', '永久注销')) {
                      await _run(() => accountDelete(params: env.account), leave: true);
                    }
                  },
            icon: const Icon(Icons.delete_forever),
            label: const Text('注销账号'),
          ),
        ],
      ),
    );
  }
}
