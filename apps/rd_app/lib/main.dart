import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:path_provider/path_provider.dart';
import 'package:shared_preferences/shared_preferences.dart';

import 'app_env.dart';
import 'home_page.dart';
import 'login_page.dart';
import 'remote_terminal.dart';
import 'sessions_page.dart';
import 'src/rust/api/account.dart';
import 'src/rust/api/client.dart';
import 'src/rust/frb_generated.dart';

// 开发联调时可用 --dart-define 预填，免去在平板上输入长串
const _defServer = String.fromEnvironment('RD_SERVER');
const _defHost = String.fromEnvironment('RD_HOST');
const _defPin = String.fromEnvironment('RD_PIN');
const _defLink = String.fromEnvironment('RD_PAIR_LINK');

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

/// 启动：已登录就进“我的宿主机”，否则进登录页。网络不通时给出重试，并保留旧的配对链接入口。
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

  void _openLegacy() => Navigator.of(context).push(MaterialPageRoute(builder: (_) => const ConnectPage()));

  Future<void> _start() async {
    setState(() => _error = null);
    final env = _env ?? await AppEnv.load();
    _env = env;
    if (!mounted) return;
    if (!env.configured) {
      Navigator.of(context).pushReplacement(MaterialPageRoute(builder: (_) => LoginPage(env: env, legacyEntry: _openLegacy)));
      return;
    }
    try {
      loadOrCreateIdentity(keyPath: env.keyPath);
      final s = await accountStatus(params: env.account);
      if (!mounted) return;
      Navigator.of(context).pushReplacement(MaterialPageRoute(
        builder: (_) => s.loggedIn ? HomePage(env: env, legacyEntry: _openLegacy) : LoginPage(env: env, legacyEntry: _openLegacy),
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
                    TextButton(onPressed: _openLegacy, child: const Text('改用配对链接连接（旧方式）')),
                  ]),
                ),
        ),
      );
}

class ConnectPage extends StatefulWidget {
  const ConnectPage({super.key});

  @override
  State<ConnectPage> createState() => _ConnectPageState();
}

class _ConnectPageState extends State<ConnectPage> {
  final _link = TextEditingController(text: _defLink);
  final _name = TextEditingController(text: 'Android 设备');
  final _server = TextEditingController();
  final _host = TextEditingController();
  final _pin = TextEditingController();
  String _myKey = '';
  String? _keyPath;
  bool _busy = false;
  String _status = '';
  String? _error;

  @override
  void initState() {
    super.initState();
    _load();
  }

  Future<void> _load() async {
    final prefs = await SharedPreferences.getInstance();
    final dir = await getApplicationSupportDirectory();
    _keyPath = '${dir.path}/device.key';
    _server.text = prefs.getString('server') ?? _defServer;
    _host.text = prefs.getString('host') ?? _defHost;
    _pin.text = prefs.getString('pin') ?? _defPin;
    _name.text = prefs.getString('name') ?? _name.text;
    try {
      _myKey = loadOrCreateIdentity(keyPath: _keyPath!);
    } catch (e) {
      _error = shortError(e);
    }
    if (mounted) setState(() {});
  }

  ConnectParams get _params => ConnectParams(
        serverUrl: _server.text.trim(),
        hostPublicHex: _host.text.trim(),
        serverPinHex: _pin.text.trim().isEmpty ? null : _pin.text.trim(),
        keyPath: _keyPath!,
      );

  Future<void> _save() async {
    final prefs = await SharedPreferences.getInstance();
    await prefs.setString('server', _server.text.trim());
    await prefs.setString('host', _host.text.trim());
    await prefs.setString('pin', _pin.text.trim());
    await prefs.setString('name', _name.text.trim());
  }

  /// 粘贴宿主机打印的配对链接：先配对（令牌单次有效），成功后保存连接信息并直接连接。
  Future<void> _pairAndConnect() async {
    setState(() {
      _busy = true;
      _error = null;
      _status = '正在配对…';
    });
    try {
      final l = parsePairingLink(link: _link.text);
      _server.text = l.serverUrl;
      _host.text = l.hostPublicHex;
      _pin.text = l.serverPinHex ?? '';
      await pairHost(params: _params, tokenHex: l.tokenHex, deviceName: _name.text.trim().isEmpty ? 'Android 设备' : _name.text.trim());
      await _save();
      _link.clear(); // 令牌已用掉，不要留着
      if (mounted) setState(() => _status = '配对成功，正在连接…');
      await _connect(alreadyBusy: true);
    } catch (e) {
      if (mounted) {
        setState(() {
          _error = shortError(e);
          _busy = false;
          _status = '';
        });
      }
    }
  }

  Future<void> _connect({bool alreadyBusy = false}) async {
    if (!alreadyBusy) {
      setState(() {
        _busy = true;
        _error = null;
        _status = '正在连接…';
      });
    }
    await _save();
    final remote = RemoteTerminal(params: _params);
    try {
      await remote.connect();
      if (!mounted) return;
      await Navigator.of(context).push(MaterialPageRoute(builder: (_) => SessionsPage(remote: remote)));
      remote.close();
    } catch (e) {
      _error = shortError(e);
    } finally {
      if (mounted) {
        setState(() {
          _busy = false;
          _status = '';
        });
      }
    }
  }

  @override
  Widget build(BuildContext context) {
    final linkReady = _link.text.trim().startsWith('rustdev://');
    final saved = _server.text.trim().isNotEmpty && _host.text.trim().length == 64;
    final pairing = <Widget>[
      const Text('首次使用：配对', style: TextStyle(fontWeight: FontWeight.bold, fontSize: 16)),
      const SizedBox(height: 4),
      const Text('在宿主机上用 --pair 启动 rd-host（或对它发 SIGUSR1），把打印出的配对链接粘贴到这里。', style: TextStyle(fontSize: 12)),
      const SizedBox(height: 8),
      TextField(
        controller: _link,
        minLines: 2,
        maxLines: 3,
        decoration: const InputDecoration(labelText: '配对链接', hintText: 'rustdev://pair?server=…', border: OutlineInputBorder()),
        onChanged: (_) => setState(() {}),
      ),
      const SizedBox(height: 8),
      TextField(controller: _name, decoration: const InputDecoration(labelText: '本设备名称（显示在宿主机上）')),
      const SizedBox(height: 12),
      FilledButton(onPressed: linkReady && !_busy && _keyPath != null ? _pairAndConnect : null, child: const Text('配对并连接')),
    ];
    final direct = <Widget>[
      const Text('已配对：直接连接', style: TextStyle(fontWeight: FontWeight.bold, fontSize: 16)),
      TextField(controller: _server, decoration: const InputDecoration(labelText: 'Server 地址'), keyboardType: TextInputType.url, onChanged: (_) => setState(() {})),
      TextField(controller: _host, decoration: const InputDecoration(labelText: '宿主机公钥（64 位十六进制）'), onChanged: (_) => setState(() {})),
      TextField(controller: _pin, decoration: const InputDecoration(labelText: 'Server 公钥（可选，用于钉扎）')),
      const SizedBox(height: 12),
      // 已有保存的连接时这是最常用的操作，用主按钮并放在最上面
      saved
          ? FilledButton(onPressed: !_busy && _keyPath != null ? _connect : null, child: const Text('连接'))
          : OutlinedButton(onPressed: null, child: const Text('连接')),
    ];
    return Scaffold(
      appBar: AppBar(title: const Text('RustDev')),
      body: ListView(
        padding: const EdgeInsets.all(16),
        children: [
          ...(saved ? [...direct, const Divider(height: 36), ...pairing] : [...pairing, const Divider(height: 36), ...direct]),
          if (_busy)
            Padding(
              padding: const EdgeInsets.only(top: 12),
              child: Row(children: [
                const SizedBox(height: 16, width: 16, child: CircularProgressIndicator(strokeWidth: 2)),
                const SizedBox(width: 10),
                Text(_status),
              ]),
            ),
          if (_error != null) Padding(padding: const EdgeInsets.only(top: 12), child: Text(_error!, style: TextStyle(color: Theme.of(context).colorScheme.error))),
          const SizedBox(height: 24),
          const Text('本机公钥', style: TextStyle(fontWeight: FontWeight.bold)),
          const SizedBox(height: 6),
          SelectableText(_myKey, style: const TextStyle(fontFamily: 'monospace', fontSize: 12)),
          TextButton.icon(
            onPressed: _myKey.isEmpty ? null : () => Clipboard.setData(ClipboardData(text: _myKey)),
            icon: const Icon(Icons.copy, size: 16),
            label: const Text('复制'),
          ),
        ],
      ),
    );
  }
}
