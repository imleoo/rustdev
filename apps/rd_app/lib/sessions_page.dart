import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import 'remote_terminal.dart';
import 'projects_page.dart';
import 'src/rust/api/client.dart';
import 'terminal_page.dart';
import 'theme.dart';
import 'usage_bar.dart';
import 'i18n.dart';
import 'cli_icon.dart';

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

  void _open(String title, String tool, {ProjectInfo? project}) {
    Navigator.of(context).push(MaterialPageRoute(builder: (_) => TerminalPage(remote: r, title: title, tool: tool, project: project))).then((_) => r.refreshSessions());
  }

  /// 接管一个本机进程：先弹确认对话框（工具、目录、会话 ID、状态、将结束原进程、busy 提示），
  /// 确认后发 Takeover，宿主机结束原进程、在 PTY 里 resume 并自动挂接，App 收到 Attached 后进入终端页。
  Future<void> _takeover(ExternalInfo info) async {
    final status = switch (info.status) {
      ExternalStatus.idle => tr('空闲', 'Idle'),
      ExternalStatus.busy => tr('忙碌', 'Busy'),
      ExternalStatus.unknown => tr('未知', 'Unknown'),
    };
    final confirmed = await showDialog<bool>(
      context: context,
      builder: (ctx) => AlertDialog(
        title: Text(tr('接管 ${info.tool}？', 'Take over ${info.tool}?')),
        content: SingleChildScrollView(
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            mainAxisSize: MainAxisSize.min,
            children: [
              Text(tr('工具：${info.tool}', 'Tool: ${info.tool}')),
              Text(tr('目录：${info.cwd}', 'Folder: ${info.cwd}')),
              if (info.sessionId != null) Text(tr('会话：${info.sessionId}', 'Session: ${info.sessionId}')),
              Text(tr('状态：$status${info.confirmed ? '' : '（会话 ID 是推测的）'}', 'Status: $status${info.confirmed ? '' : ' (session ID is a guess)'}')),
              const SizedBox(height: 8),
              Text(tr('接管会结束原进程，再在宿主机里用 resume 续上同一个对话。只延续对话，不延续屏幕。', 'Taking over ends the original process and resumes the same conversation on the host. The conversation carries over; the screen does not.')),
              if (info.status == ExternalStatus.busy)
                Text(tr('它正在忙碌，接管会打断它。', 'It is busy; taking over interrupts it.'), style: TextStyle(color: Colors.amberAccent)),
            ],
          ),
        ),
        actions: [
          TextButton(onPressed: () => Navigator.pop(ctx, false), child: Text(tr('取消', 'Cancel'))),
          FilledButton(
            onPressed: info.sessionId == null ? null : () => Navigator.pop(ctx, true),
            child: Text(tr('接管', 'Take over')),
          ),
        ],
      ),
    );
    if (confirmed != true) return;
    if (!r.takeover(info, force: info.status == ExternalStatus.busy)) {
      if (mounted) {
        ScaffoldMessenger.of(context).showSnackBar(SnackBar(content: Text(tr('连接已断开，请等重新连上后再接管', 'Disconnected. Wait until reconnected before taking over'))));
      }
      return;
    }
    _open(tr('${info.tool} 接管', '${info.tool} takeover'), info.tool);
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
                ListTile(title: Text(tr('本机其他终端里的 AI 工具', 'AI tools in other terminals'), style: TextStyle(fontWeight: FontWeight.bold))),
                if (list.isEmpty && !loaded)
                  ListTile(leading: SizedBox(width: 20, height: 20, child: CircularProgressIndicator(strokeWidth: 2)), title: Text(tr('正在读取…', 'Loading…'))),
                if (list.isEmpty && loaded)
                  ListTile(title: Text(tr('本机其他终端里没有在运行的、可接管的 AI CLI', 'No AI CLI that can be taken over is running in other terminals'))),
                for (final e in list)
                  ListTile(
                    leading: Icon(e.status == ExternalStatus.idle ? Icons.play_circle_outline : Icons.hourglass_top, color: e.status == ExternalStatus.idle ? Colors.green : Colors.orange),
                    title: Text('${e.tool}  #${e.pid}'),
                    subtitle: Text('${e.cwd}\n${e.tty}　${e.status == ExternalStatus.idle ? tr('空闲', 'Idle') : e.status == ExternalStatus.busy ? tr('忙碌', 'Busy') : tr('未知', 'Unknown')}${e.confirmed ? '' : '　会话 ID 是推测的'}'),
                    isThreeLine: true,
                    enabled: e.sessionId != null,
                    trailing: e.sessionId == null ? Text(tr('不能接管', 'Cannot take over')) : const Icon(Icons.chevron_right),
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

  /// 先选项目再选工具：会话的归属靠启动目录认定，不带项目建出来的会话对不上任何项目
  Future<void> _newSession() async {
    final picked = await Navigator.of(context).push<ProjectInfo>(MaterialPageRoute(builder: (_) => ProjectsPage(remote: r, pick: true, allowNone: true)));
    if (!mounted || picked == null) return;
    final project = identical(picked, noProject) ? null : picked;
    showModalBottomSheet<void>(
      context: context,
      builder: (ctx) => SafeArea(
        child: ValueListenableBuilder<List<String>>(
          valueListenable: r.tools,
          builder: (_, tools, _) => ListView(
            shrinkWrap: true,
            children: [
              ListTile(title: Text(project == null ? tr('选择工具', 'Choose a tool') : tr('在 ${project.name} 里启动', 'Start in ${project.name}'), style: const TextStyle(fontWeight: FontWeight.bold))),
              if (tools.isEmpty && !r.toolsLoaded.value) ListTile(leading: SizedBox(width: 20, height: 20, child: CircularProgressIndicator(strokeWidth: 2)), title: Text(tr('正在读取工具…', 'Loading tools…'))),
              if (tools.isEmpty && r.toolsLoaded.value) ListTile(title: Text(tr('宿主机没有登记任何工具', 'The host has no tools registered'))),
              for (final t in tools)
                ListTile(
                  leading: const Icon(Icons.terminal),
                  title: Text(t),
                  onTap: () {
                    Navigator.of(ctx).pop();
                    if (!(project == null ? r.newSession(t) : r.newSessionInProject(t, project.id))) {
                      ScaffoldMessenger.of(context).showSnackBar(SnackBar(content: Text(tr('连接已断开，请等重新连上后再新建会话', 'Disconnected. Wait until reconnected before creating a session'))));
                      return;
                    }
                    _open(project == null ? t : '$t · ${project.name}', t, project: project);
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
              Text(tr('会话', 'Sessions'), style: TextStyle(fontWeight: FontWeight.bold)),
              if (r.sessionsLoaded.value) ...[
                const SizedBox(width: 8),
                _Pill(label: '${r.sessions.value.length}', color: AppColors.muted),
              ],
            ],
          ),
          if (r.sessionsLoaded.value)
            Text(tr('活跃会话 · $_running', 'Active sessions · $_running'), style: theme.textTheme.bodySmall?.copyWith(color: AppColors.muted)),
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
              tooltip: tr('本机其他终端里的 AI 工具', 'AI tools in other terminals'),
              onPressed: _showExternal,
            ),
          ),
          IconButton(
            icon: const Icon(Icons.folder_outlined),
            tooltip: tr('项目', 'Projects'),
            onPressed: () => Navigator.of(context).push(MaterialPageRoute(builder: (_) => ProjectsPage(remote: r))),
          ),
          IconButton(
            icon: const Icon(Icons.refresh),
            tooltip: tr('刷新', 'Refresh'),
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
                LinkState.connected => (AppColors.success, tr('已连接', 'Connected')),
                LinkState.reconnecting => (AppColors.warning, tr('重连中…', 'Reconnecting…')),
                LinkState.connecting => (AppColors.warning, tr('连接中…', 'Connecting…')),
                _ => (AppColors.danger, tr('已断开', 'Disconnected')),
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
      floatingActionButton: FloatingActionButton.extended(onPressed: _newSession, icon: const Icon(Icons.add), label: Text(tr('新建会话', 'New session'))),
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
                Padding(
                  padding: EdgeInsets.symmetric(vertical: 80),
                  child: Column(children: [CircularProgressIndicator(), SizedBox(height: 16), Text(tr('正在读取会话…', 'Loading sessions…'))]),
                )
              else if (list.isEmpty)
                Padding(
                  padding: EdgeInsets.symmetric(vertical: 80, horizontal: 24),
                  child: Text(tr('宿主机上还没有会话\n点右下角新建', 'No sessions on the host yet\nTap the button below to create one'), textAlign: TextAlign.center),
                )
              else ...[
                Padding(
                  padding: const EdgeInsets.fromLTRB(2, 12, 2, 6),
                  child: Text(tr('活动会话 (${list.length})', 'Sessions (${list.length})'), style: Theme.of(context).textTheme.titleMedium?.copyWith(fontWeight: FontWeight.bold)),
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
      title: Text(tr('结束 ${s.name} $id？', 'End ${s.name} $id?')),
      content: Text(tr('会话里的进程会被终止。', 'Processes in the session will be terminated.')),
      actions: [
        TextButton(onPressed: () => Navigator.pop(ctx), child: Text(tr('取消', 'Cancel'))),
        TextButton(
          style: TextButton.styleFrom(foregroundColor: Theme.of(ctx).colorScheme.error),
          onPressed: () {
            Navigator.pop(ctx);
            r.kill(s.id);
          },
          child: Text(tr('结束', 'End')),
        ),
      ],
    ),
  );

  Widget _sessionCard(SessionInfo s, bool waiting) {
    final theme = Theme.of(context);
    final id = '#${s.id % 0x1000000}';
    final (status, color) = waiting
        ? (tr('需要确认', 'Needs approval'), Colors.amberAccent)
        : !s.running
        ? (tr('已结束', 'Ended'), AppColors.muted)
        : s.attached > 0
        ? (tr('运行中', 'Running'), AppColors.success)
        : (tr('无客户端挂接', 'No client attached'), AppColors.muted);
    return Card(
      key: ValueKey(s.id),
      child: InkWell(
        onTap: () {
          r.attach(s.id);
          _open('${s.name} $id', s.name);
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
                            CliIcon(s.name),
                          ],
                        ),
                      ),
                      if (s.running)
                        IconButton(icon: const Icon(Icons.close), tooltip: tr('结束会话', 'End session'), onPressed: () => _confirmKill(s, id))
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
                          tooltip: tr('复制路径', 'Copy path'),
                          visualDensity: VisualDensity.compact,
                          onPressed: () async {
                            final messenger = ScaffoldMessenger.of(context);
                            await Clipboard.setData(ClipboardData(text: s.cwd));
                            messenger.showSnackBar(SnackBar(content: Text(tr('已复制路径', 'Path copied'))));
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
                        _Chip(Icons.people_outline, tr('${s.attached} 个客户端已挂接', '${s.attached} clients attached'), color: s.attached > 0 ? AppColors.success : null)
                      else
                        _Chip(Icons.logout, tr('退出码 ${s.exitCode ?? '未知'}', 'Exit code ${s.exitCode ?? '?'}')),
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
