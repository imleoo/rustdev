import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import 'remote_terminal.dart';
import 'projects_page.dart';
import 'src/rust/api/client.dart';
import 'terminal_page.dart';
import 'theme.dart';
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
    r.listExternal(); // 应用栏图标上的数量
    // 宿主机不主动推送列表：会话在电脑上结束后，靠这里定时刷新让它消失
    _timer = Timer.periodic(const Duration(seconds: 5), (_) {
      if (!mounted || !(ModalRoute.of(context)?.isCurrent ?? false)) return;
      r.refreshSessions();
      // 用量变得慢，一分钟问一次就够
      if (_timer!.tick % 12 == 0) {
        r.refreshUsage();
        r.listExternal();
      }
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

  int get _running => r.sessions.value.where((s) => s.running).length;

  Widget _title() {
    final theme = Theme.of(context);
    return ListenableBuilder(
      listenable: Listenable.merge([r.sessions, r.sessionsLoaded]),
      builder: (_, _) => Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Row(
            mainAxisSize: MainAxisSize.min,
            children: [
              const Text('会话', style: TextStyle(fontWeight: FontWeight.bold)),
              if (r.sessionsLoaded.value) ...[
                const SizedBox(width: 8),
                _Pill(label: '${r.sessions.value.length}', color: AppColors.muted),
              ],
            ],
          ),
          if (r.sessionsLoaded.value)
            Text('活跃会话 · $_running', style: theme.textTheme.bodySmall?.copyWith(color: AppColors.muted)),
        ],
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    return Scaffold(
      appBar: AppBar(
        toolbarHeight: 68,
        title: _title(),
        actions: [
          ValueListenableBuilder<List<ExternalInfo>>(
            valueListenable: r.externals,
            builder: (_, list, _) => IconButton(
              icon: Badge(
                isLabelVisible: list.isNotEmpty,
                label: Text('${list.length}'),
                backgroundColor: AppColors.primary,
                textColor: Colors.white,
                child: const Icon(Icons.terminal),
              ),
              tooltip: '本机其他终端里的 AI 工具',
              onPressed: _showExternal,
            ),
          ),
          IconButton(
            icon: const Icon(Icons.folder_outlined),
            tooltip: '项目',
            onPressed: () => Navigator.of(context).push(MaterialPageRoute(builder: (_) => ProjectsPage(remote: r))),
          ),
          IconButton(
            icon: const Icon(Icons.refresh),
            tooltip: '刷新',
            onPressed: () {
              r.refreshSessions();
              r.refreshUsage();
              r.listExternal();
            },
          ),
          ValueListenableBuilder<LinkState>(
            valueListenable: r.state,
            builder: (_, st, _) {
              final (color, label) = switch (st) {
                LinkState.connected => (AppColors.success, '已连接'),
                LinkState.reconnecting => (AppColors.warning, '重连中…'),
                LinkState.connecting => (AppColors.warning, '连接中…'),
                _ => (AppColors.danger, '已断开'),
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
      body: _body(),
      floatingActionButton: FloatingActionButton.extended(onPressed: _newSession, icon: const Icon(Icons.add), label: const Text('新建会话')),
    );
  }

  /// 用量卡片与会话卡片在同一个列表里滚动：卡片较高，固定在顶部会挤掉会话。
  Widget _body() {
    return ListenableBuilder(
      listenable: Listenable.merge([r.sessions, r.sessionsLoaded, r.waitingSessions, r.usage]),
      builder: (context, _) {
        final list = r.sessions.value;
        // 第一份列表到达之前，空只表示还没拿到，不能说“没有会话”
        final loading = list.isEmpty && !r.sessionsLoaded.value;
        return RefreshIndicator(
          onRefresh: () async => r.refreshSessions(),
          child: ListView(
            physics: const AlwaysScrollableScrollPhysics(),
            padding: const EdgeInsets.fromLTRB(14, 8, 14, 96),
            children: [
              UsageBar(live: r.usage, onRefresh: r.refreshUsage),
              if (loading)
                const Padding(
                  padding: EdgeInsets.symmetric(vertical: 80),
                  child: Column(children: [CircularProgressIndicator(), SizedBox(height: 16), Text('正在读取会话…')]),
                )
              else if (list.isEmpty)
                const Padding(
                  padding: EdgeInsets.symmetric(vertical: 80, horizontal: 24),
                  child: Text('宿主机上还没有会话\n点右下角新建', textAlign: TextAlign.center),
                )
              else ...[
                Padding(
                  padding: const EdgeInsets.fromLTRB(2, 12, 2, 6),
                  child: Text('活动会话 (${list.length})', style: Theme.of(context).textTheme.titleMedium?.copyWith(fontWeight: FontWeight.bold)),
                ),
                for (final s in list) _sessionCard(s, r.waitingSessions.value.contains(s.id)),
              ],
            ],
          ),
        );
      },
    );
  }

  void _confirmKill(SessionInfo s, String id) => showDialog<void>(
    context: context,
    builder: (ctx) => AlertDialog(
      title: Text('结束 ${s.name} $id？'),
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
  );

  Widget _sessionCard(SessionInfo s, bool waiting) {
    final theme = Theme.of(context);
    final id = '#${s.id % 0x1000000}';
    final (status, color) = waiting
        ? ('需要确认', Colors.amberAccent)
        : !s.running
        ? ('已结束', AppColors.muted)
        : s.attached > 0
        ? ('运行中', AppColors.success)
        : ('无客户端挂接', AppColors.muted);
    return Card(
      key: ValueKey(s.id),
      child: InkWell(
        onTap: () {
          r.attach(s.id);
          _open('${s.name} $id');
        },
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            Container(
              color: AppColors.cardHeader,
              padding: const EdgeInsets.fromLTRB(16, 8, 12, 8),
              child: Row(
                children: [
                  Expanded(child: Text('${s.name} $id', style: const TextStyle(color: AppColors.muted), overflow: TextOverflow.ellipsis)),
                  _Pill(label: status, color: color, dot: true),
                ],
              ),
            ),
            const Divider(height: 1),
            Padding(
              padding: const EdgeInsets.fromLTRB(16, 4, 4, 14),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Row(
                    children: [
                      Icon(s.running ? Icons.play_circle : Icons.stop_circle, color: s.running ? AppColors.success : AppColors.muted),
                      const SizedBox(width: 10),
                      Expanded(
                        child: Row(
                          children: [
                            Flexible(
                              child: Text(
                                s.cwd.isEmpty ? s.name : projectName(s.cwd),
                                style: theme.textTheme.titleMedium?.copyWith(fontWeight: FontWeight.bold),
                                overflow: TextOverflow.ellipsis,
                              ),
                            ),
                            const SizedBox(width: 8),
                            const Icon(Icons.terminal, size: 16, color: AppColors.muted),
                          ],
                        ),
                      ),
                      if (s.running)
                        IconButton(icon: const Icon(Icons.close), tooltip: '结束会话', onPressed: () => _confirmKill(s, id))
                      else
                        const SizedBox(height: 48),
                    ],
                  ),
                  if (s.cwd.isNotEmpty)
                    Row(
                      children: [
                        const Icon(Icons.folder_outlined, size: 16, color: AppColors.muted),
                        const SizedBox(width: 8),
                        Flexible(
                          child: Text(
                            s.cwd,
                            maxLines: 1,
                            overflow: TextOverflow.ellipsis,
                            style: const TextStyle(fontFamily: 'monospace', fontSize: 12.5, color: AppColors.muted),
                          ),
                        ),
                        IconButton(
                          icon: const Icon(Icons.copy, size: 15, color: AppColors.muted),
                          tooltip: '复制路径',
                          visualDensity: VisualDensity.compact,
                          onPressed: () async {
                            final messenger = ScaffoldMessenger.of(context);
                            await Clipboard.setData(ClipboardData(text: s.cwd));
                            messenger.showSnackBar(const SnackBar(content: Text('已复制路径')));
                          },
                        ),
                      ],
                    ),
                  Wrap(
                    spacing: 8,
                    runSpacing: 6,
                    children: [
                      _Chip(Icons.aspect_ratio, '${s.cols} × ${s.rows}'),
                      if (s.running)
                        _Chip(Icons.people_outline, '${s.attached} 个客户端已挂接', color: s.attached > 0 ? AppColors.success : null)
                      else
                        _Chip(Icons.logout, '退出码 ${s.exitCode ?? '未知'}'),
                    ],
                  ),
                ],
              ),
            ),
          ],
        ),
      ),
    );
  }
}

/// 圆角状态标签。
class _Pill extends StatelessWidget {
  const _Pill({required this.label, required this.color, this.dot = false});
  final String label;
  final Color color;
  final bool dot;

  @override
  Widget build(BuildContext context) => Container(
    padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 3),
    decoration: BoxDecoration(color: color.withValues(alpha: 0.14), borderRadius: BorderRadius.circular(20)),
    child: Row(
      mainAxisSize: MainAxisSize.min,
      children: [
        if (dot) ...[Icon(Icons.circle, size: 8, color: color), const SizedBox(width: 6)],
        Text(label, style: TextStyle(fontSize: 12, color: color)),
      ],
    ),
  );
}

class _Chip extends StatelessWidget {
  const _Chip(this.icon, this.label, {this.color});
  final IconData icon;
  final String label;
  final Color? color;

  @override
  Widget build(BuildContext context) => Container(
    padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 5),
    decoration: BoxDecoration(color: color?.withValues(alpha: 0.14) ?? AppColors.chip, borderRadius: BorderRadius.circular(8)),
    child: Row(
      mainAxisSize: MainAxisSize.min,
      children: [
        Icon(icon, size: 14, color: color ?? AppColors.muted),
        const SizedBox(width: 6),
        Flexible(child: Text(label, style: TextStyle(fontSize: 12, color: color ?? AppColors.muted))),
      ],
    ),
  );
}
