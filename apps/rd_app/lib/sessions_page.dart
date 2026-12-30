import 'dart:async';

import 'package:flutter/material.dart';

import 'remote_terminal.dart';
import 'projects_page.dart';
import 'src/rust/api/client.dart';
import 'terminal_page.dart';
import 'usage_bar.dart';

/// 会话所属项目名：启动目录的最后一段。宿主机可能是 Windows，两种分隔符都认。
String projectName(String cwd) {
  final parts = cwd.split(RegExp(r'[/\\]')).where((p) => p.isNotEmpty);
  return parts.isEmpty ? cwd : parts.last;
}

class SessionsPage extends StatefulWidget {
  const SessionsPage({super.key, required this.remote});
  final RemoteTerminal remote;

  @override
  State<SessionsPage> createState() => _SessionsPageState();
}

class _SessionsPageState extends State<SessionsPage> {
  RemoteTerminal get r => widget.remote;
  Timer? _timer;

  @override
  void initState() {
    super.initState();
    r.lastError.addListener(_showError);
    // 宿主机不主动推送列表：会话在电脑上结束后，靠这里定时刷新让它消失
    _timer = Timer.periodic(const Duration(seconds: 5), (_) {
      if (!mounted || !(ModalRoute.of(context)?.isCurrent ?? false)) return;
      r.refreshSessions();
      // 用量变得慢，一分钟问一次就够
      if (_timer!.tick % 12 == 0) r.refreshUsage();
    });
  }

  @override
  void dispose() {
    _timer?.cancel();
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

  /// 接管一个本机进程：先弹确认对话框（工具、目录、会话 ID、状态、将结束原进程、busy 提示），
  /// 确认后发 Takeover，宿主机结束原进程、在 PTY 里 resume 并自动挂接，App 收到 Attached 后进入终端页。
  Future<void> _takeover(ExternalInfo info) async {
    final status = switch (info.status) {
      ExternalStatus.idle => '空闲',
      ExternalStatus.busy => '忙碌',
      ExternalStatus.unknown => '未知',
    };
    final confirmed = await showDialog<bool>(
      context: context,
      builder: (ctx) => AlertDialog(
        title: Text('接管 ${info.tool}？'),
        content: SingleChildScrollView(
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            mainAxisSize: MainAxisSize.min,
            children: [
              Text('工具：${info.tool}'),
              Text('目录：${info.cwd}'),
              if (info.sessionId != null) Text('会话：${info.sessionId}'),
              Text('状态：$status${info.confirmed ? '' : '（会话 ID 是推测的）'}'),
              const SizedBox(height: 8),
              const Text('接管会结束原进程，再在宿主机里用 resume 续上同一个对话。只延续对话，不延续屏幕。'),
              if (info.status == ExternalStatus.busy)
                const Text('它正在忙碌，接管会打断它。', style: TextStyle(color: Colors.amberAccent)),
            ],
          ),
        ),
        actions: [
          TextButton(onPressed: () => Navigator.pop(ctx, false), child: const Text('取消')),
          FilledButton(
            onPressed: info.sessionId == null ? null : () => Navigator.pop(ctx, true),
            child: const Text('接管'),
          ),
        ],
      ),
    );
    if (confirmed != true) return;
    if (!r.takeover(info, force: info.status == ExternalStatus.busy)) {
      if (mounted) {
        ScaffoldMessenger.of(context).showSnackBar(const SnackBar(content: Text('连接已断开，请等重新连上后再接管')));
      }
      return;
    }
    _open('${info.tool} 接管');
  }

  /// 显示本机其他终端里正在运行、可以接管的 AI CLI。
  void _showExternal() {
    r.listExternal();
    showModalBottomSheet<void>(
      context: context,
      builder: (ctx) => SafeArea(
        child: ValueListenableBuilder<List<ExternalInfo>>(
          valueListenable: r.externals,
          builder: (_, list, _) => ValueListenableBuilder<bool>(
            valueListenable: r.externalsLoaded,
            builder: (_, loaded, _) => ListView(
              shrinkWrap: true,
              children: [
                const ListTile(title: Text('本机其他终端里的 AI 工具', style: TextStyle(fontWeight: FontWeight.bold))),
                if (list.isEmpty && !loaded)
                  const ListTile(leading: SizedBox(width: 20, height: 20, child: CircularProgressIndicator(strokeWidth: 2)), title: Text('正在读取…')),
                if (list.isEmpty && loaded)
                  const ListTile(title: Text('本机其他终端里没有在运行的、可接管的 AI CLI')),
                for (final e in list)
                  ListTile(
                    leading: Icon(e.status == ExternalStatus.idle ? Icons.play_circle_outline : Icons.hourglass_top, color: e.status == ExternalStatus.idle ? Colors.green : Colors.orange),
                    title: Text('${e.tool}  #${e.pid}'),
                    subtitle: Text('${e.cwd}\n${e.tty}　${e.status == ExternalStatus.idle ? '空闲' : e.status == ExternalStatus.busy ? '忙碌' : '未知'}${e.confirmed ? '' : '　会话 ID 是推测的'}'),
                    isThreeLine: true,
                    enabled: e.sessionId != null,
                    trailing: e.sessionId == null ? const Text('不能接管') : const Icon(Icons.chevron_right),
                    onTap: e.sessionId == null ? null : () {
                      Navigator.of(ctx).pop();
                      _takeover(e);
                    },
                  ),
              ],
            ),
          ),
        ),
      ),
    );
  }

  void _newSession() {
    showModalBottomSheet<void>(
      context: context,
      builder: (ctx) => SafeArea(
        child: ValueListenableBuilder<List<String>>(
          valueListenable: r.tools,
          builder: (_, tools, _) => ListView(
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
            icon: const Icon(Icons.devices_other),
            tooltip: '本机其他终端里的 AI 工具',
            onPressed: _showExternal,
          ),
          IconButton(
            icon: const Icon(Icons.folder_copy_outlined),
            tooltip: '项目',
            onPressed: () => Navigator.of(context).push(MaterialPageRoute(builder: (_) => ProjectsPage(remote: r))),
          ),
          IconButton(
            icon: const Icon(Icons.refresh),
            tooltip: '刷新',
            onPressed: () {
              r.refreshSessions();
              r.refreshUsage();
            },
          ),
          ValueListenableBuilder<LinkState>(
            valueListenable: r.state,
            builder: (_, st, _) {
              final (color, label) = switch (st) {
                LinkState.connected => (Colors.greenAccent, '已连接'),
                LinkState.reconnecting => (Colors.orangeAccent, '重连中…'),
                LinkState.connecting => (Colors.orangeAccent, '连接中…'),
                _ => (Colors.redAccent, '已断开'),
              };
              return Padding(
                padding: const EdgeInsets.only(right: 12),
                child: Tooltip(
                  message: label,
                  child: Center(
                    child: Row(mainAxisSize: MainAxisSize.min, children: [
                      Icon(Icons.circle, size: 10, color: color),
                      if (st != LinkState.connected) ...[
                        const SizedBox(width: 6),
                        Text(label, style: const TextStyle(fontSize: 12)),
                      ],
                    ]),
                  ),
                ),
              );
            },
          ),
        ],
      ),
      body: Column(
        children: [
          ValueListenableBuilder<List<ToolUsage>>(valueListenable: r.usage, builder: (_, list, _) => UsageBar(usage: list)),
          Expanded(child: _sessionList()),
        ],
      ),
      floatingActionButton: FloatingActionButton.extended(onPressed: _newSession, icon: const Icon(Icons.add), label: const Text('新建会话')),
    );
  }

  Widget _sessionList() {
    return ListenableBuilder(
        listenable: Listenable.merge([r.sessions, r.sessionsLoaded, r.waitingSessions]),
        builder: (_, _) {
          final list = r.sessions.value;
          // 第一份列表到达之前，空只表示还没拿到，不能说“没有会话”
          if (list.isEmpty && !r.sessionsLoaded.value) {
            return const Center(child: Column(mainAxisSize: MainAxisSize.min, children: [CircularProgressIndicator(), SizedBox(height: 16), Text('正在读取会话…')]));
          }
          return RefreshIndicator(
            onRefresh: () async => r.refreshSessions(),
            child: list.isEmpty
                ? ListView(
                    physics: const AlwaysScrollableScrollPhysics(),
                    children: const [
                      Padding(
                        padding: EdgeInsets.symmetric(vertical: 80, horizontal: 24),
                        child: Text('宿主机上还没有会话\n点右下角新建', textAlign: TextAlign.center),
                      ),
                    ],
                  )
                : ListView.separated(
                    physics: const AlwaysScrollableScrollPhysics(),
                    itemCount: list.length,
                    separatorBuilder: (_, _) => const Divider(height: 1),
                    itemBuilder: (_, i) {
                      final s = list[i];
                      final waiting = r.waitingSessions.value.contains(s.id);
                      return ListTile(
                        leading: Icon(s.running ? Icons.play_circle : Icons.stop_circle, color: s.running ? Colors.green : Colors.grey),
                        title: Row(
                          children: [
                            Flexible(child: Text('${s.name}  #${s.id % 0x1000000}', overflow: TextOverflow.ellipsis)),
                            if (waiting) ...[
                              const SizedBox(width: 8),
                              Container(
                                padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 2),
                                decoration: BoxDecoration(
                                  color: Colors.amber.withValues(alpha: 0.18),
                                  border: Border.all(color: Colors.amber.withValues(alpha: 0.5)),
                                  borderRadius: BorderRadius.circular(8),
                                ),
                                child: const Row(
                                  mainAxisSize: MainAxisSize.min,
                                  children: [
                                    Icon(Icons.notifications_active, size: 13, color: Colors.amberAccent),
                                    SizedBox(width: 2),
                                    Text('需要确认', style: TextStyle(fontSize: 11, fontWeight: FontWeight.bold, color: Colors.amberAccent)),
                                  ],
                                ),
                              ),
                            ],
                          ],
                        ),
                        subtitle: Column(
                          crossAxisAlignment: CrossAxisAlignment.start,
                          children: [
                            if (s.cwd.isNotEmpty) ...[
                              Text(projectName(s.cwd), style: TextStyle(fontWeight: FontWeight.bold, color: Theme.of(context).colorScheme.primary)),
                              Text(s.cwd, maxLines: 1, overflow: TextOverflow.ellipsis),
                            ],
                            Text(s.running ? '${s.cols}×${s.rows}　${s.attached} 个客户端已挂接' : '已结束，退出码 ${s.exitCode ?? '未知'}'),
                          ],
                        ),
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
                                        style: TextButton.styleFrom(foregroundColor: Theme.of(ctx).colorScheme.error),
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
                  ),
          );
        },
    );
  }
}
