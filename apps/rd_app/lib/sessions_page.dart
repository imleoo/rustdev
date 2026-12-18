import 'package:flutter/material.dart';

import 'remote_terminal.dart';
import 'projects_page.dart';
import 'terminal_page.dart';

class SessionsPage extends StatefulWidget {
  const SessionsPage({super.key, required this.remote});
  final RemoteTerminal remote;

  @override
  State<SessionsPage> createState() => _SessionsPageState();
}

class _SessionsPageState extends State<SessionsPage> {
  RemoteTerminal get r => widget.remote;

  @override
  void initState() {
    super.initState();
    r.lastError.addListener(_showError);
  }

  @override
  void dispose() {
    r.lastError.removeListener(_showError);
    super.dispose();
  }

  void _showError() {
    final e = r.lastError.value;
    // 重连期间状态已经在应用栏显示，不再弹出提示；只提示宿主机返回的业务错误
    if (e == null || !mounted || r.state.value == LinkState.reconnecting) return;
    ScaffoldMessenger.of(context)
      ..hideCurrentSnackBar()
      ..showSnackBar(SnackBar(content: Text(e), duration: const Duration(seconds: 4)));
  }

  void _open(String title) {
    Navigator.of(context).push(MaterialPageRoute(builder: (_) => TerminalPage(remote: r, title: title))).then((_) => r.refreshSessions());
  }

  void _newSession() {
    showModalBottomSheet<void>(
      context: context,
      builder: (ctx) => SafeArea(
        child: ValueListenableBuilder<List<String>>(
          valueListenable: r.tools,
          builder: (_, tools, __) => ListView(
            shrinkWrap: true,
            children: [
              const ListTile(title: Text('选择工具', style: TextStyle(fontWeight: FontWeight.bold))),
              if (tools.isEmpty && !r.toolsLoaded.value) const ListTile(leading: SizedBox(width: 20, height: 20, child: CircularProgressIndicator(strokeWidth: 2)), title: Text('正在读取工具…')),
              if (tools.isEmpty && r.toolsLoaded.value) const ListTile(title: Text('宿主机没有登记任何工具')),
              for (final t in tools)
                ListTile(
                  leading: const Icon(Icons.terminal),
                  title: Text(t),
                  onTap: () {
                    Navigator.of(ctx).pop();
                    if (!r.newSession(t)) {
                      ScaffoldMessenger.of(context).showSnackBar(const SnackBar(content: Text('连接已断开，请等重新连上后再新建会话')));
                      return;
                    }
                    _open(t);
                  },
                ),
            ],
          ),
        ),
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    return Scaffold(
      appBar: AppBar(
        title: const Text('会话'),
        actions: [
          IconButton(
            icon: const Icon(Icons.folder_copy_outlined),
            tooltip: '项目',
            onPressed: () => Navigator.of(context).push(MaterialPageRoute(builder: (_) => ProjectsPage(remote: r))),
          ),
          IconButton(icon: const Icon(Icons.refresh), onPressed: r.refreshSessions),
          ValueListenableBuilder<LinkState>(
            valueListenable: r.state,
            builder: (_, st, __) => Padding(
              padding: const EdgeInsets.only(right: 12),
              child: Center(
                child: Text(switch (st) {
                  LinkState.connected => '已连接',
                  LinkState.reconnecting => '重连中…',
                  LinkState.connecting => '连接中…',
                  _ => '已断开',
                }),
              ),
            ),
          ),
        ],
      ),
      body: ListenableBuilder(
        listenable: Listenable.merge([r.sessions, r.sessionsLoaded]),
        builder: (_, __) {
          final list = r.sessions.value;
          // 第一份列表到达之前，空只表示还没拿到，不能说“没有会话”
          if (list.isEmpty && !r.sessionsLoaded.value) {
            return const Center(child: Column(mainAxisSize: MainAxisSize.min, children: [CircularProgressIndicator(), SizedBox(height: 16), Text('正在读取会话…')]));
          }
          return list.isEmpty
            ? const Center(child: Text('宿主机上还没有会话\n点右下角新建', textAlign: TextAlign.center))
            : ListView.separated(
                itemCount: list.length,
                separatorBuilder: (_, __) => const Divider(height: 1),
                itemBuilder: (_, i) {
                  final s = list[i];
                  return ListTile(
                    leading: Icon(s.running ? Icons.play_circle : Icons.stop_circle, color: s.running ? Colors.green : Colors.grey),
                    title: Text('${s.name}  #${s.id % 0x1000000}'),
                    subtitle: Text(s.running ? '${s.cols}×${s.rows}　${s.attached} 个客户端已挂接' : '已结束，退出码 ${s.exitCode ?? '未知'}'),
                    trailing: s.running
                        ? IconButton(
                            icon: const Icon(Icons.close),
                            tooltip: '结束会话',
                            onPressed: () => showDialog<void>(
                              context: context,
                              builder: (ctx) => AlertDialog(
                                title: Text('结束 ${s.name} #${s.id % 0x1000000}？'),
                                content: const Text('会话里的进程会被终止。'),
                                actions: [
                                  TextButton(onPressed: () => Navigator.pop(ctx), child: const Text('取消')),
                                  TextButton(
                                    onPressed: () {
                                      Navigator.pop(ctx);
                                      r.kill(s.id);
                                    },
                                    child: const Text('结束'),
                                  ),
                                ],
                              ),
                            ),
                          )
                        : null,
                    onTap: () {
                      r.attach(s.id);
                      _open('${s.name} #${s.id % 0x1000000}');
                    },
                  );
                },
              );
        },
      ),
      floatingActionButton: FloatingActionButton.extended(onPressed: _newSession, icon: const Icon(Icons.add), label: const Text('新建会话')),
    );
  }
}
