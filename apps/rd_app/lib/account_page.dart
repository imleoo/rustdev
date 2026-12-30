import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import 'app_env.dart';
import 'remote_terminal.dart' show shortError;
import 'src/rust/api/account.dart';
import 'self_update.dart';
import 'theme.dart';
import 'update_check.dart';
import 'i18n.dart';
import 'language_dialog.dart';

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

  /// 本次打开页面后手动检查的结果；没查过就不显示，免得冒充“已是最新”。
  bool? _outdated;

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
            TextButton(onPressed: () => Navigator.of(ctx).pop(false), child: Text(tr('取消', 'Cancel'))),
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
        title: Text(tr('重命名设备', 'Rename device')),
        content: TextFormField(
          initialValue: d.name,
          onChanged: (value) => input = value,
          autofocus: true,
          maxLength: 64,
          textInputAction: TextInputAction.done,
          onFieldSubmitted: (v) => Navigator.of(ctx).pop(v),
        ),
        actions: [
          TextButton(onPressed: () => Navigator.of(ctx).pop(), child: Text(tr('取消', 'Cancel'))),
          FilledButton(onPressed: () => Navigator.of(ctx).pop(input), child: Text(tr('保存', 'Save'))),
        ],
      ),
    );
    if (!mounted || name == null || name.trim().isEmpty) return;
    await _run(() => accountRenameDevice(params: env.account, idHex: d.idHex, name: name.trim()));
  }

  Future<void> _remove(AccountDevice d) async {
    final ok = await _confirm(tr('移除设备', 'Remove device'), tr('移除“${d.name}”后，它会立刻断开，需要重新登录或重新添加才能再用。', '“${d.name}” will be disconnected at once. It has to sign in or be added again before it can be used.'), tr('移除', 'Remove'), destructive: true);
    if (ok) await _run(() => accountRemoveDevice(params: env.account, idHex: d.idHex));
  }

  Future<void> _checkSelfUpdate() async {
    try {
      final update = await SelfUpdate.instance.fetch();
      if (!mounted) return;
      setState(() => _outdated = update != null);
      if (update == null) {
        _snack(tr('已是最新版本（$appVersion）', 'Up to date ($appVersion)'));
      } else {
        await SelfUpdate.instance.prompt(update);
      }
    } catch (e) {
      if (mounted) _snack(tr('检查新版本失败：${shortError(e)}', 'Update check failed: ${shortError(e)}'));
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
      setState(() => _outdated = switch (result) {
            UpdateCheckUpToDate() => false,
            UpdateCheckAvailable() => true,
            UpdateCheckFailed() => null,
          });
      switch (result) {
        case UpdateCheckUpToDate():
          _snack(tr('已是最新版本（$appVersion）', 'Up to date ($appVersion)'));
        case UpdateCheckAvailable(:final tag, :final url):
          showDialog<void>(
            context: context,
            builder: (ctx) => AlertDialog(
              title: Text(tr('有新版本', 'Update available')),
              content: Text(tr('最新版本是 $tag（当前 $appVersion）。\n下载地址：$url\n\n请手动下载更新；本应用不会自动安装。', 'The latest version is $tag (you have $appVersion).\nDownload: $url\n\nPlease download it yourself; this app will not install it.')),
              actions: [
                FilledButton(onPressed: () => Navigator.of(ctx).pop(), child: Text(tr('知道了', 'OK'))),
              ],
            ),
          );
        case UpdateCheckFailed(:final message):
          _snack(tr('检查新版本失败：$message', 'Update check failed: $message'));
      }
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  Future<void> _copy(String text, String what) async {
    await Clipboard.setData(ClipboardData(text: text));
    if (mounted) _snack(tr('已复制$what', 'Copied $what'));
  }

  void _securityGuide() => showDialog<void>(
        context: context,
        builder: (ctx) => AlertDialog(
          scrollable: true,
          title: Text(tr('安全指南', 'Security guide')),
          content: Text(
            tr(
              '核对指纹：在电脑上查看宿主机日志里的指纹，和本页对应设备的指纹逐段比较。\n\n'
                  '发现不认识的设备：在它右侧菜单里选“移除”，它会立刻断开。\n\n'
                  '固定中继公钥：打包时带上中继公钥，应用只连接持有对应私钥的中继。',
              'Check fingerprints: find the fingerprint in the host log on your computer and compare it block by block with the one on this page.\n\n'
                  'Unknown device: choose “Remove” from its menu and it is disconnected at once.\n\n'
                  'Pin the relay key: build the app with the relay public key so it only connects to a relay holding the matching private key.',
            ),
          ),
          actions: [
            FilledButton(onPressed: () => Navigator.of(ctx).pop(), child: Text(tr('知道了', 'OK'))),
          ],
        ),
      );

  Future<void> _logout() async {
    if (await _confirm(tr('退出登录', 'Sign out'), tr('退出后本设备不再属于这个账号，需要重新用验证码登录。宿主机上的会话不受影响。', 'This device will leave the account and needs a new code to sign in again. Sessions on your hosts are not affected.'), tr('退出', 'Sign out'))) {
      await _run(() => accountLogout(params: env.account), leave: true);
    }
  }

  Future<void> _deleteAccount() async {
    if (await _confirm(tr('注销账号', 'Delete account'), tr('将永久删除这个账号和它名下的全部设备登记，不可恢复。宿主机上正在运行的会话不会被删除，但这些设备都将无法再通过账号连接。', 'This permanently deletes the account and all of its device registrations. It cannot be undone. Running sessions on your hosts are not deleted, but none of these devices can connect through the account any more.'), tr('永久注销', 'Delete forever'), destructive: true)) {
      await _run(() => accountDelete(params: env.account), leave: true);
    }
  }

  @override
  Widget build(BuildContext context) {
    final contact = _account?.contact;
    return Scaffold(
      appBar: AppBar(
        title: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Text(tr('账号与设备', 'Account & devices')),
            Text(
              [?contact, tr('${_devices.length} 台关联设备', '${_devices.length} linked devices')].join(' · '),
              overflow: TextOverflow.ellipsis,
              style: const TextStyle(fontSize: 13, color: AppColors.muted),
            ),
          ],
        ),
        actions: [
          IconButton(tooltip: tr('刷新', 'Refresh'), onPressed: _busy ? null : _load, icon: const Icon(Icons.refresh)),
        ],
      ),
      body: SafeArea(
        top: false,
        child: ListView(
          padding: const EdgeInsets.fromLTRB(16, 8, 16, 16),
          children: [
            if (_busy) const LinearProgressIndicator(),
            if (_error != null) Padding(padding: const EdgeInsets.all(8), child: Text(_error!, style: TextStyle(color: Theme.of(context).colorScheme.error))),
            _SectionTitle(tr('关联设备 (${_devices.length})', 'Linked devices (${_devices.length})')),
            for (final d in _devices)
              _DeviceCard(
                d,
                onCopy: () => _copy(d.fingerprint, tr('指纹', 'fingerprint')),
                onRename: () => _rename(d),
                onRemove: () => _remove(d),
              ),
            _tip(),
            if (_serverKey != null) _relayKey(_serverKey!),
            _SectionTitle(tr('软件与系统', 'Software')),
            _software(),
            _SectionTitle(tr('账户操作', 'Account')),
            OutlinedButton.icon(
              style: OutlinedButton.styleFrom(
                minimumSize: const Size.fromHeight(52),
                foregroundColor: Theme.of(context).colorScheme.onSurface,
                backgroundColor: AppColors.cardHeader,
                side: const BorderSide(color: AppColors.border),
              ),
              onPressed: _busy ? null : _logout,
              icon: const Icon(Icons.logout),
              label: Text(tr('退出登录', 'Sign out'), style: TextStyle(fontSize: 16)),
            ),
            const SizedBox(height: 12),
            TextButton.icon(
              style: TextButton.styleFrom(foregroundColor: AppColors.danger),
              onPressed: _busy ? null : _deleteAccount,
              icon: const Icon(Icons.warning_amber_rounded),
              label: Text(tr('注销账号', 'Delete account'), style: TextStyle(fontSize: 16)),
            ),
            Text(
              tr('注销将永久清除账号与设备数据', 'Deleting erases your account and device data for good'),
              textAlign: TextAlign.center,
              style: TextStyle(fontSize: 12, color: AppColors.muted),
            ),
          ],
        ),
      ),
    );
  }

  Widget _tip() => Card(
        color: AppColors.warning.withValues(alpha: 0.10),
        shape: RoundedRectangleBorder(
          borderRadius: BorderRadius.circular(16),
          side: BorderSide(color: AppColors.warning.withValues(alpha: 0.35)),
        ),
        child: Padding(
          padding: const EdgeInsets.fromLTRB(16, 12, 4, 4),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.end,
            children: [
              Row(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Icon(Icons.lightbulb_outline, color: AppColors.warning),
                  SizedBox(width: 12),
                  Expanded(
                    child: Padding(
                      padding: EdgeInsets.only(right: 12),
                      child: Text(
                        tr('指纹是设备公钥的摘要，可与宿主机日志核对。\n账号模式下，哪些设备属于同一账号由服务器决定。', 'A fingerprint is a digest of the device’s public key; compare it with the host log.\nWith accounts, the server decides which devices belong together.'),
                        style: TextStyle(fontSize: 13),
                      ),
                    ),
                  ),
                ],
              ),
              TextButton(
                style: TextButton.styleFrom(
                  foregroundColor: AppColors.warning,
                  visualDensity: VisualDensity.compact,
                ),
                onPressed: _securityGuide,
                child: Text(tr('安全指南 ›', 'Security guide ›')),
              ),
            ],
          ),
        ),
      );

  Widget _relayKey(String key) {
    final pinned = env.pin.trim().isNotEmpty;
    return Card(
      child: Padding(
        padding: const EdgeInsets.all(16),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Wrap(
              spacing: 12,
              runSpacing: 6,
              crossAxisAlignment: WrapCrossAlignment.center,
              children: [
                Text(tr('中继公钥', 'Relay public key'), style: TextStyle(fontSize: 16, fontWeight: FontWeight.w600)),
                pinned
                    ? _Pill(tr('✓ 与固定值一致', '✓ Matches pinned key'), AppColors.success)
                    : _Pill(tr('未固定', 'Not pinned'), AppColors.warning),
              ],
            ),
            const SizedBox(height: 10),
            Row(
              children: [
                Expanded(
                  child: Container(
                    padding: const EdgeInsets.all(10),
                    decoration: BoxDecoration(
                      color: AppColors.background,
                      borderRadius: BorderRadius.circular(10),
                    ),
                    child: SelectableText(key, style: const TextStyle(fontSize: 12, fontFamily: 'monospace')),
                  ),
                ),
                const SizedBox(width: 10),
                OutlinedButton.icon(
                  onPressed: () => _copy(key, tr('中继公钥', 'Relay public key')),
                  icon: const Icon(Icons.copy, size: 18),
                  label: Text(tr('复制', 'Copy')),
                ),
              ],
            ),
          ],
        ),
      ),
    );
  }

  Widget _software() => Card(
        child: Column(
          children: [
            ListTile(
              leading: const Icon(Icons.system_update_alt, color: AppColors.muted),
              title: Text(tr('检查新版本', 'Check for updates')),
              subtitle: Text(tr('当前版本 v$appVersion', 'Current version v$appVersion'), style: const TextStyle(color: AppColors.muted)),
              trailing: Row(
                mainAxisSize: MainAxisSize.min,
                children: [
                  if (_outdated != null) _Pill(_outdated! ? tr('有新版本', 'Update available') : tr('已是最新版本', 'Up to date'), AppColors.muted),
                  const Icon(Icons.chevron_right, color: AppColors.muted),
                ],
              ),
              onTap: _busy ? null : _checkUpdate,
            ),
            const Divider(height: 1, indent: 56, endIndent: 16),
            ListTile(
              leading: const Icon(Icons.language, color: AppColors.muted),
              title: const Text('语言 / Language'),
              subtitle: Text(languageName(appLanguage.value), style: const TextStyle(color: AppColors.muted)),
              trailing: const Icon(Icons.chevron_right, color: AppColors.muted),
              onTap: () async {
                final before = isZh;
                await showLanguageDialog(context);
                // 页面上的报错是按旧语言生成的，重新读一遍
                if (mounted && before != isZh) await _load();
              },
            ),
            const Divider(height: 1, indent: 56, endIndent: 16),
            ListTile(
              leading: const Icon(Icons.description_outlined, color: AppColors.muted),
              title: Text(tr('开源许可与声明', 'Open-source licenses')),
              trailing: const Icon(Icons.chevron_right, color: AppColors.muted),
              onTap: () => showLicensePage(
                context: context,
                applicationName: 'RustDev',
                applicationLegalese: 'Apache-2.0',
              ),
            ),
          ],
        ),
      );
}

class _SectionTitle extends StatelessWidget {
  const _SectionTitle(this.text);
  final String text;

  @override
  Widget build(BuildContext context) => Padding(
        padding: const EdgeInsets.fromLTRB(0, 12, 0, 6),
        child: Text(text, style: const TextStyle(fontSize: 15, color: AppColors.muted)),
      );
}

class _Pill extends StatelessWidget {
  const _Pill(this.text, this.color, {this.solid = false});
  final String text;
  final Color color;
  final bool solid;

  @override
  Widget build(BuildContext context) => Container(
        padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 3),
        decoration: BoxDecoration(
          color: solid ? color : color.withValues(alpha: 0.14),
          borderRadius: BorderRadius.circular(20),
        ),
        child: Text(text, style: TextStyle(fontSize: 12, color: solid ? Colors.white : color)),
      );
}

class _DeviceCard extends StatelessWidget {
  const _DeviceCard(this.device, {required this.onCopy, required this.onRename, required this.onRemove});
  final AccountDevice device;
  final VoidCallback onCopy;
  final VoidCallback onRename;
  final VoidCallback onRemove;

  IconData get _icon {
    final name = device.name.toLowerCase();
    if (device.isHost) {
      return name.contains('macbook') || name.contains('laptop') ? Icons.laptop : Icons.dns_outlined;
    }
    return name.contains('桌面端') ? Icons.desktop_windows_outlined : Icons.smartphone;
  }

  @override
  Widget build(BuildContext context) {
    final d = device;
    final color = d.isSelf
        ? AppColors.accent
        : d.online
            ? AppColors.info
            : AppColors.muted;
    return Card(
      child: Padding(
        padding: const EdgeInsets.fromLTRB(14, 14, 2, 14),
        child: Row(
          children: [
            IconTile(_icon, color, size: 48),
            const SizedBox(width: 14),
            Expanded(
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Wrap(
                    spacing: 10,
                    crossAxisAlignment: WrapCrossAlignment.center,
                    children: [
                      Text(d.name, style: const TextStyle(fontSize: 16, fontWeight: FontWeight.w600)),
                      if (d.isSelf) _Pill(tr('本机', 'This device'), AppColors.primary, solid: true),
                    ],
                  ),
                  const SizedBox(height: 6),
                  Wrap(
                    spacing: 8,
                    children: [
                      _Pill(d.isHost ? tr('宿主机', 'Host') : tr('手机', 'Phone'), d.isHost || d.online ? AppColors.info : AppColors.muted),
                      d.online ? _Pill(tr('● 在线', '● Online'), AppColors.success) : _Pill(tr('● 离线', '● Offline'), AppColors.muted),
                    ],
                  ),
                  InkWell(
                    onTap: onCopy,
                    child: Padding(
                      padding: const EdgeInsets.only(top: 6, bottom: 2),
                      // 指纹要逐段核对，窄屏上缩小而不是截断
                      child: FittedBox(
                        fit: BoxFit.scaleDown,
                        alignment: Alignment.centerLeft,
                        child: Row(
                          children: [
                            Text(tr('指纹: ${d.fingerprint}', 'Fingerprint: ${d.fingerprint}'), style: const TextStyle(fontSize: 13, color: AppColors.muted)),
                            const SizedBox(width: 6),
                            Icon(Icons.copy, size: 15, color: AppColors.muted, semanticLabel: tr('复制指纹', 'Copy fingerprint')),
                          ],
                        ),
                      ),
                    ),
                  ),
                ],
              ),
            ),
            PopupMenuButton<String>(
              tooltip: tr('更多操作', 'More'),
              onSelected: (v) => v == 'rename' ? onRename() : onRemove(),
              itemBuilder: (ctx) => [
                PopupMenuItem(value: 'rename', child: Text(tr('重命名', 'Rename'))),
                if (!d.isSelf)
                  PopupMenuItem(
                    value: 'remove',
                    child: Text(tr('移除', 'Remove'), style: TextStyle(color: Theme.of(ctx).colorScheme.error)),
                  ),
              ],
            ),
          ],
        ),
      ),
    );
  }
}
