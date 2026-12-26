import 'package:flutter/material.dart';

import 'remote_terminal.dart';
import 'src/rust/api/client.dart';

/// 在宿主机上克隆仓库：从 `gh` 账号的 GitHub 仓库里选，或直接填地址。
class ClonePage extends StatefulWidget {
  const ClonePage({super.key, required this.remote});
  final RemoteTerminal remote;

  @override
  State<ClonePage> createState() => _ClonePageState();
}

class _ClonePageState extends State<ClonePage> {
  final _source = TextEditingController();
  final _filter = TextEditingController();
  List<GithubRepo>? _repos;
  String? _reposError;
  String? _parent;
  String? _error;
  bool _cloning = false;

  @override
  void initState() {
    super.initState();
    _loadHome();
    _loadRepos();
  }

  @override
  void dispose() {
    _source.dispose();
    _filter.dispose();
    super.dispose();
  }

  Future<void> _loadHome() async {
    try {
      final home = await widget.remote.browseDir('');
      if (mounted) setState(() => _parent ??= home.path);
    } catch (e) {
      if (mounted) setState(() => _error = '读取宿主机目录失败：${shortError(e)}');
    }
  }

  Future<void> _loadRepos() async {
    setState(() {
      _repos = null;
      _reposError = null;
    });
    try {
      final repos = await widget.remote.githubRepos();
      if (mounted) setState(() => _repos = repos);
    } catch (e) {
      // 宿主机给的原因（没装 gh、没登录）要完整显示
      if (mounted) setState(() => _reposError = '$e');
    }
  }

  Future<void> _pickDir() async {
    final picked = await Navigator.of(context).push<String>(MaterialPageRoute(builder: (_) => DirPickerPage(remote: widget.remote, start: _parent ?? '')));
    if (picked != null && mounted) setState(() => _parent = picked);
  }

  Future<void> _clone() async {
    final source = _source.text.trim();
    final parent = _parent;
    if (source.isEmpty || parent == null || _cloning) return;
    FocusScope.of(context).unfocus();
    setState(() {
      _cloning = true;
      _error = null;
    });
    final messenger = ScaffoldMessenger.of(context);
    try {
      final path = await widget.remote.cloneRepo(source, parent);
      widget.remote.refreshProjects();
      messenger.showSnackBar(SnackBar(content: Text('已克隆到 $path')));
      if (mounted) Navigator.of(context).pop();
    } catch (e) {
      if (!mounted) return;
      setState(() {
        _cloning = false;
        _error = '$e' == '连接已断开' ? '连接已断开。宿主机会继续克隆，完成后出现在项目列表里' : '$e';
      });
    }
  }

  @override
  Widget build(BuildContext context) {
    final filter = _filter.text.toLowerCase();
    final shown = _repos?.where((r) => r.fullName.toLowerCase().contains(filter) || r.description.toLowerCase().contains(filter)).toList();
    final reposError = _reposError;
    return Scaffold(
      appBar: AppBar(title: const Text('克隆仓库')),
      body: Column(children: [
        Padding(
          padding: const EdgeInsets.fromLTRB(12, 12, 12, 0),
          child: TextField(
            controller: _source,
            enabled: !_cloning,
            autocorrect: false,
            decoration: const InputDecoration(labelText: 'owner/name 或仓库地址', border: OutlineInputBorder()),
            onChanged: (_) => setState(() {}),
          ),
        ),
        ListTile(
          leading: const Icon(Icons.folder_outlined),
          title: const Text('克隆到'),
          subtitle: Text(_parent ?? '读取中…'),
          trailing: const Icon(Icons.chevron_right),
          enabled: !_cloning && _parent != null,
          onTap: _pickDir,
        ),
        if (_error != null) Padding(padding: const EdgeInsets.symmetric(horizontal: 12), child: Text(_error!, style: const TextStyle(color: Colors.orangeAccent))),
        Padding(
          padding: const EdgeInsets.all(12),
          child: SizedBox(
            width: double.infinity,
            child: FilledButton(
              onPressed: _cloning || _parent == null || _source.text.trim().isEmpty ? null : _clone,
              child: Text(_cloning ? '正在克隆…' : '克隆'),
            ),
          ),
        ),
        if (_cloning) const LinearProgressIndicator(minHeight: 2),
        const Divider(height: 1),
        Expanded(
          child: reposError != null
              ? Center(
                  child: Padding(
                    padding: const EdgeInsets.all(24),
                    child: Column(mainAxisSize: MainAxisSize.min, children: [
                      Text(reposError, textAlign: TextAlign.center),
                      const SizedBox(height: 12),
                      OutlinedButton(onPressed: _loadRepos, child: const Text('重试')),
                    ]),
                  ),
                )
              : shown == null
                  ? const Center(child: CircularProgressIndicator())
                  : Column(children: [
                      Padding(
                        padding: const EdgeInsets.fromLTRB(12, 8, 12, 0),
                        child: TextField(
                          controller: _filter,
                          autocorrect: false,
                          decoration: const InputDecoration(hintText: '筛选 GitHub 仓库', prefixIcon: Icon(Icons.search), isDense: true),
                          onChanged: (_) => setState(() {}),
                        ),
                      ),
                      Expanded(
                        child: shown.isEmpty
                            ? const Center(child: Text('没有匹配的仓库'))
                            : ListView.builder(
                                itemCount: shown.length,
                                itemBuilder: (_, i) {
                                  final r = shown[i];
                                  return ListTile(
                                    dense: true,
                                    leading: Icon(r.private ? Icons.lock_outline : Icons.public),
                                    title: Text(r.fullName),
                                    subtitle: r.description.isEmpty ? null : Text(r.description, maxLines: 1, overflow: TextOverflow.ellipsis),
                                    selected: _source.text == r.fullName,
                                    enabled: !_cloning,
                                    onTap: () => setState(() => _source.text = r.fullName),
                                  );
                                },
                              ),
                      ),
                    ]),
        ),
      ]),
    );
  }
}

/// 选宿主机上的一个目录，返回它的绝对路径。
class DirPickerPage extends StatefulWidget {
  const DirPickerPage({super.key, required this.remote, required this.start});
  final RemoteTerminal remote;
  final String start;

  @override
  State<DirPickerPage> createState() => _DirPickerPageState();
}

class _DirPickerPageState extends State<DirPickerPage> {
  late Future<HostEvent_Browse> _listing = widget.remote.browseDir(widget.start);

  void _open(String path) => setState(() {
        _listing = widget.remote.browseDir(path);
      });

  /// 宿主机可能是 Windows，分隔符跟着它给的路径走。
  static String _child(String parent, String name) {
    final sep = parent.startsWith('/') ? '/' : r'\';
    return parent.endsWith(sep) ? '$parent$name' : '$parent$sep$name';
  }

  @override
  Widget build(BuildContext context) {
    return FutureBuilder<HostEvent_Browse>(
      future: _listing,
      builder: (context, snap) {
        final done = snap.connectionState == ConnectionState.done;
        final l = done ? snap.data : null;
        final parent = l?.parent;
        return Scaffold(
          appBar: AppBar(title: const Text('选择目录')),
          body: !done
              ? const Center(child: CircularProgressIndicator())
              : l == null
                  ? Center(
                      child: Column(mainAxisSize: MainAxisSize.min, children: [
                        Padding(padding: const EdgeInsets.all(24), child: Text('${snap.error}')),
                        OutlinedButton(onPressed: () => _open(''), child: const Text('回到主目录')),
                      ]),
                    )
                  : ListView(children: [
                      ListTile(title: Text(l.path, style: const TextStyle(fontWeight: FontWeight.bold))),
                      if (parent != null) ListTile(dense: true, leading: const Icon(Icons.arrow_upward), title: const Text('上一级'), onTap: () => _open(parent)),
                      for (final name in l.dirs) ListTile(dense: true, leading: const Icon(Icons.folder, color: Colors.amberAccent), title: Text(name), onTap: () => _open(_child(l.path, name))),
                      if (l.truncated) const ListTile(title: Text('目录太多，只列出前面一部分')),
                    ]),
          floatingActionButton: l == null ? null : FloatingActionButton.extended(onPressed: () => Navigator.of(context).pop(l.path), icon: const Icon(Icons.check), label: const Text('选择此目录')),
        );
      },
    );
  }
}
