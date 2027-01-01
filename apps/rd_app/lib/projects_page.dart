import 'dart:convert';

import 'package:flutter/material.dart';
import 'package:flutter/rendering.dart';

import 'clone_page.dart';
import 'code_highlight.dart';
import 'image_page.dart';
import 'markdown_page.dart';
import 'pdf_page.dart';
import 'remote_terminal.dart';
import 'src/rust/api/client.dart';
import 'terminal_page.dart';
import 'theme.dart';
import 'i18n.dart';

String _ago(int? unixSecs) {
  if (unixSecs == null) return '';
  final d = DateTime.now().difference(DateTime.fromMillisecondsSinceEpoch(unixSecs * 1000));
  if (d.inMinutes < 1) return tr('刚刚', 'just now');
  if (d.inHours < 1) return tr('${d.inMinutes} 分钟前', '${d.inMinutes} min ago');
  if (d.inDays < 1) return tr('${d.inHours} 小时前', '${d.inHours} h ago');
  if (d.inDays < 60) return tr('${d.inDays} 天前', '${d.inDays} d ago');
  return tr('${d.inDays ~/ 30} 个月前', '${d.inDays ~/ 30} mo ago');
}

String _size(int n) {
  if (n < 1024) return '$n B';
  if (n < 1024 * 1024) return '${(n / 1024).toStringAsFixed(1)} KB';
  return '${(n / 1024 / 1024).toStringAsFixed(1)} MB';
}

/// 选项目时表示“不指定项目”：区别于直接返回（取消）
const noProject = ProjectInfo(id: '', name: '', relPath: '', dirty: false);

/// 宿主机上可用的项目：显式打开的目录，以及可发现根目录下的 Git 仓库。
class ProjectsPage extends StatefulWidget {
  const ProjectsPage({super.key, required this.remote, this.pick = false, this.allowNone = false});
  final RemoteTerminal remote;
  final bool pick;
  /// 选择时是否给出“不指定项目”；它固定在列表上方，项目读不出来时也能点
  final bool allowNone;

  @override
  State<ProjectsPage> createState() => _ProjectsPageState();
}

class _ProjectsPageState extends State<ProjectsPage> with WidgetsBindingObserver {
  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
    widget.remote.refreshProjects();
  }

  @override
  void dispose() {
    WidgetsBinding.instance.removeObserver(this);
    super.dispose();
  }

  @override
  void didChangeAppLifecycleState(AppLifecycleState state) {
    // 从后台回来时刷新一次：用户可能刚在宿主机上打开或关闭了项目
    if (state == AppLifecycleState.resumed) {
      widget.remote.refreshProjects();
    }
  }

  @override
  Widget build(BuildContext context) {
    final r = widget.remote;
    return Scaffold(
      appBar: AppBar(
        title: Text(widget.pick ? tr('选择会话项目', 'Choose a project') : tr('项目', 'Projects')),
        actions: [
          if (!widget.pick)
            ValueListenableBuilder<int>(
              valueListenable: r.hostMinor,
              builder: (_, _, _) => r.canUploadOrClone
                  ? IconButton(
                      icon: const Icon(Icons.download),
                      tooltip: tr('克隆仓库', 'Clone repository'),
                      onPressed: () => Navigator.of(context).push(MaterialPageRoute<void>(builder: (_) => ClonePage(remote: r))),
                    )
                  : const SizedBox.shrink(),
            ),
          ValueListenableBuilder<bool>(
            valueListenable: r.projectsLoading,
            builder: (_, loading, _) => IconButton(icon: const Icon(Icons.refresh), tooltip: tr('重新读取', 'Reload'), onPressed: loading ? null : r.refreshProjects),
          ),
        ],
      ),
      body: Column(children: [
        if (widget.allowNone)
          ListTile(
            leading: const Icon(Icons.home_outlined),
            title: Text(tr('不指定项目', 'No project')),
            subtitle: Text(tr('在宿主机默认目录启动，会话不归属任何项目', "Starts in the host's default folder; the session belongs to no project")),
            onTap: () => Navigator.pop(context, noProject),
          ),
        Expanded(child: ListenableBuilder(
        listenable: Listenable.merge([r.projects, r.projectsLoading, r.projectsError]),
        builder: (_, _) {
          final list = r.projects.value;
          final loading = r.projectsLoading.value;
          final error = r.projectsError.value;
          // 先看是不是还在读：读完之前“空列表”只表示还没拿到，不能说“没有项目”
          if (list.isEmpty && loading) {
            return Center(
              child: Padding(
                padding: EdgeInsets.all(24),
                child: Column(mainAxisSize: MainAxisSize.min, children: [
                  CircularProgressIndicator(),
                  SizedBox(height: 16),
                  Text(tr('正在读取项目…\n读取宿主机已打开和可发现的项目', 'Loading projects…\nReading open and discoverable projects on the host'), textAlign: TextAlign.center),
                ]),
              ),
            );
          }
          if (list.isEmpty && error != null) {
            return Center(
              child: Padding(
                padding: const EdgeInsets.all(24),
                child: Column(mainAxisSize: MainAxisSize.min, children: [
                  const Icon(Icons.error_outline, size: 36),
                  const SizedBox(height: 12),
                  Text(tr('读取项目失败：$error', 'Could not load projects: $error'), textAlign: TextAlign.center),
                  const SizedBox(height: 16),
                  FilledButton(onPressed: r.refreshProjects, child: Text(tr('重试', 'Retry'))),
                ]),
              ),
            );
          }
          if (list.isEmpty) {
            return Center(child: Padding(padding: EdgeInsets.all(24), child: Text(tr('宿主机没有可显示的项目\n\n可在宿主机设置里开启家目录/添加可发现目录，或打开项目目录后点右上角刷新', 'The host has no projects to show\n\nIn host settings, enable the home folder or add discoverable folders, or open a project folder and tap refresh at the top right'), textAlign: TextAlign.center)));
          }
          return Column(children: [
            if (loading) const LinearProgressIndicator(minHeight: 2),
            if (error != null) Container(width: double.infinity, color: Colors.orange.shade900, padding: const EdgeInsets.all(8), child: Text(tr('刷新失败：$error', 'Refresh failed: $error'))),
            Expanded(
              child: ListView.builder(
                padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 6),
                itemCount: list.length,
                itemBuilder: (_, i) {
                  final p = list[i];
                  return Card(child: ListTile(
                    leading: IconTile(Icons.folder_special, p.dirty ? AppColors.warning : AppColors.success),
                    title: Text(p.name),
                    subtitle: Text([
                      if (widget.pick && p.relPath != p.name && p.relPath != '.') p.relPath,
                      if (p.branch != null) p.branch!,
                      if (p.dirty) tr('● 有改动', '● Modified'),
                      if (p.lastCommit != null) p.lastCommit!,
                      if (p.lastCommitTime != null) _ago(p.lastCommitTime!.toInt()),
                    ].join('　')),
                    isThreeLine: false,
                    onTap: () {
                      if (widget.pick) {
                        Navigator.pop(context, p);
                      } else {
                        Navigator.of(context).push(MaterialPageRoute(builder: (_) => ProjectPage(remote: r, project: p)));
                      }
                    },
                  ));
                },
              ),
            ),
          ]);
        },
        )),
      ]),
    );
  }
}

class ProjectPage extends StatelessWidget {
  const ProjectPage({super.key, required this.remote, required this.project});
  final RemoteTerminal remote;
  final ProjectInfo project;

  void _launch(BuildContext context) {
    showModalBottomSheet<void>(
      context: context,
      builder: (ctx) => SafeArea(
        child: ValueListenableBuilder<List<String>>(
          valueListenable: remote.tools,
          builder: (_, tools, _) => ListView(shrinkWrap: true, children: [
            ListTile(title: Text(tr('在 ${project.name} 里启动', 'Start in ${project.name}'), style: const TextStyle(fontWeight: FontWeight.bold))),
            for (final t in tools)
              ListTile(
                leading: const Icon(Icons.terminal),
                title: Text(t),
                onTap: () {
                  Navigator.of(ctx).pop();
                  if (!remote.newSessionInProject(t, project.id)) {
                    ScaffoldMessenger.of(context).showSnackBar(SnackBar(content: Text(tr('连接已断开，请等重新连上后再新建会话', 'Disconnected. Wait until reconnected before creating a session'))));
                    return;
                  }
                  Navigator.of(context)
                      .push(MaterialPageRoute(builder: (_) => TerminalPage(remote: remote, title: '$t · ${project.name}', tool: t, project: project)))
                      .then((_) => remote.refreshSessions());
                },
              ),
          ]),
        ),
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    return DefaultTabController(
      length: 2,
      child: Scaffold(
        appBar: AppBar(
          title: Text(project.name),
          bottom: TabBar(tabs: [Tab(text: tr('文件', 'Files')), Tab(text: tr('改动', 'Changes'))]),
        ),
        body: TabBarView(children: [
          DirView(remote: remote, project: project.id, path: ''),
          ChangesView(remote: remote, project: project.id),
        ]),
        floatingActionButton: FloatingActionButton.extended(onPressed: () => _launch(context), icon: const Icon(Icons.play_arrow), label: Text(tr('在此启动', 'Start here'))),
      ),
    );
  }
}

/// 一个目录的内容。点目录进入下一层，点文件查看。
class DirView extends StatefulWidget {
  const DirView({super.key, required this.remote, required this.project, required this.path});
  final RemoteTerminal remote;
  final String project;
  final String path;

  @override
  State<DirView> createState() => _DirViewState();
}

class _DirViewState extends State<DirView> with AutomaticKeepAliveClientMixin {
  late Future<List<DirEntry>> _entries;

  @override
  bool get wantKeepAlive => true;

  @override
  void initState() {
    super.initState();
    _entries = widget.remote.listDir(widget.project, widget.path);
  }

  String _join(String name) => widget.path.isEmpty ? name : '${widget.path}/$name';

  @override
  Widget build(BuildContext context) {
    super.build(context);
    return FutureBuilder<List<DirEntry>>(
      future: _entries,
      builder: (_, snap) {
        if (snap.connectionState != ConnectionState.done) return const Center(child: CircularProgressIndicator());
        if (snap.hasError) {
          return Center(
            child: Padding(
              padding: const EdgeInsets.all(24),
              child: Column(
                mainAxisSize: MainAxisSize.min,
                children: [
                  Text('${snap.error}', textAlign: TextAlign.center),
                  const SizedBox(height: 12),
                  OutlinedButton(
                    onPressed: () => setState(() {
                      _entries = widget.remote.listDir(widget.project, widget.path);
                    }),
                    child: Text(tr('重试', 'Retry')),
                  ),
                ],
              ),
            ),
          );
        }
        final list = snap.data!;
        if (list.isEmpty) return Center(child: Text(tr('空目录', 'Empty folder')));
        return ListView.builder(
          itemCount: list.length,
          itemBuilder: (_, i) {
            final e = list[i];
            return ListTile(
              dense: true,
              leading: Icon(e.isDir ? Icons.folder : isImageName(e.name) ? Icons.image_outlined : Icons.description_outlined, color: e.isDir ? Colors.amberAccent : null),
              title: Text(e.name),
              trailing: e.isDir ? null : Text(_size(e.size.toInt()), style: const TextStyle(fontSize: 12)),
              onTap: () {
                final next = _join(e.name);
                Navigator.of(context).push(MaterialPageRoute(
                  builder: (_) => e.isDir
                      ? Scaffold(appBar: AppBar(title: Text(next)), body: DirView(remote: widget.remote, project: widget.project, path: next))
                      : projectFilePage(widget.remote, widget.project, next),
                ));
              },
            );
          },
        );
      },
    );
  }
}

/// 带行号的 Markdown 链接也按源码定位，避免预览排版改变行号。
Widget projectFilePage(RemoteTerminal remote, String project, String path, {int? line, int? column}) {
  if (isPdfName(path)) {
    return PdfPage(remote: remote, project: project, path: path);
  }
  if (isImageName(path)) {
    return ImagePage(remote: remote, project: project, path: path);
  }
  if (line == null && isMarkdownName(path)) {
    return MarkdownPage(remote: remote, project: project, path: path);
  }
  return FilePage(remote: remote, project: project, path: path, line: line, column: column);
}

class FilePage extends StatefulWidget {
  const FilePage({super.key, required this.remote, required this.project, required this.path, this.line, this.column});
  final RemoteTerminal remote;
  final String project;
  final String path;
  final int? line;
  final int? column;

  @override
  State<FilePage> createState() => _FilePageState();
}

class _FilePageState extends State<FilePage> {
  late Future<HostEvent_File> _file = widget.remote.readFile(widget.project, widget.path);
  final _source = GlobalKey();
  bool _positioned = false;
  // 同一个文件只上色一次，重建界面时直接复用
  late String _highlighted;
  TextSpan? _span;

  TextSpan _colored(String text) {
    if (_span == null || _highlighted != text) {
      _highlighted = text;
      _span = highlightCode(text, languageForPath(widget.path));
    }
    return _span!;
  }

  Widget _content(String text) {
    const style = TextStyle(fontFamily: 'monospace', fontSize: 13, height: 1.35);
    final line = widget.line;
    final colored = _colored(text);
    if (line == null) return SelectableText.rich(colored, style: style);
    var start = 0;
    for (var i = 1; i < line; i++) {
      start = text.indexOf('\n', start) + 1;
      if (start == 0) {
        return Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
          Text(tr('显示的内容中没有第 $line 行', 'Line $line is not in the shown content'), style: const TextStyle(color: Colors.orangeAccent)),
          SelectableText.rich(colored, style: style),
        ]);
      }
    }
    final newline = text.indexOf('\n', start);
    final end = newline < 0 ? text.length : newline;
    final row = text.substring(start, end);
    // 列号按 Unicode 码点计数；Flutter 的文本偏移使用 UTF-16。
    final skip = (widget.column ?? 1) - 1;
    final prefix = String.fromCharCodes(row.runes.take(skip));
    final offset = start + prefix.length;
    final mark = widget.column == null ? '' : String.fromCharCodes(row.runes.skip(skip).take(1));
    if (!_positioned) {
      _positioned = true;
      WidgetsBinding.instance.addPostFrameCallback((_) {
        final paragraph = _source.currentContext?.findRenderObject() as RenderParagraph?;
        if (paragraph == null) return;
        final at = paragraph.getOffsetForCaret(TextPosition(offset: offset), Rect.zero);
        paragraph.showOnScreen(rect: Rect.fromCenter(center: at, width: 140, height: 180));
      });
    }
    final colors = Theme.of(context).colorScheme;
    return SelectionArea(child: Builder(builder: (context) => RichText(
      key: _source,
      selectionRegistrar: SelectionContainer.maybeOf(context),
      selectionColor: DefaultSelectionStyle.of(context).selectionColor,
      textScaler: MediaQuery.textScalerOf(context),
      text: TextSpan(style: DefaultTextStyle.of(context).style.merge(style), children: [
        markRanges(colored, [
          (from: start, to: end, style: TextStyle(backgroundColor: colors.primaryContainer, color: colors.onPrimaryContainer)),
          if (mark.isNotEmpty) (from: offset, to: offset + mark.length, style: TextStyle(backgroundColor: colors.primary, color: colors.onPrimary)),
        ]),
      ]),
    )));
  }

  @override
  Widget build(BuildContext context) {
    return Scaffold(
      appBar: AppBar(
        title: Text(widget.path.split('/').last, overflow: TextOverflow.ellipsis),
        actions: [
          if (widget.line != null) Padding(
            padding: const EdgeInsets.only(right: 16),
            child: Text(tr('第 ${widget.line} 行${widget.column == null ? '' : ' · 第 ${widget.column} 列'}', 'Line ${widget.line}${widget.column == null ? '' : ' · column ${widget.column}'}')),
          ),
        ],
      ),
      body: FutureBuilder<HostEvent_File>(
        future: _file,
        builder: (_, snap) {
          if (snap.connectionState != ConnectionState.done) return const Center(child: CircularProgressIndicator());
          if (snap.hasError) {
            return Center(
              child: Padding(
                padding: const EdgeInsets.all(24),
                child: Column(
                  mainAxisSize: MainAxisSize.min,
                  children: [
                    Text('${snap.error}', textAlign: TextAlign.center),
                    const SizedBox(height: 12),
                    OutlinedButton(
                      onPressed: () => setState(() {
                        _file = widget.remote.readFile(widget.project, widget.path);
                      }),
                      child: Text(tr('重试', 'Retry')),
                    ),
                  ],
                ),
              ),
            );
          }
          final f = snap.data!;
          if (f.binary) return Center(child: Text(tr('二进制文件，${_size(f.size.toInt())}，不显示内容', 'Binary file, ${_size(f.size.toInt())}, content not shown')));
          final text = const Utf8Decoder(allowMalformed: true).convert(f.data);
          return Column(children: [
            if (f.truncated)
              Container(width: double.infinity, color: Colors.orange.shade900, padding: const EdgeInsets.all(8), child: Text(tr('文件共 ${_size(f.size.toInt())}，只显示前 ${_size(f.data.length)}', 'File is ${_size(f.size.toInt())}; showing the first ${_size(f.data.length)}'))),
            Expanded(
              child: SingleChildScrollView(
                child: SingleChildScrollView(
                  scrollDirection: Axis.horizontal,
                  padding: const EdgeInsets.all(8),
                  child: _content(text),
                ),
              ),
            ),
          ]);
        },
      ),
    );
  }
}

/// `git status` 与 diff。
class ChangesView extends StatefulWidget {
  const ChangesView({super.key, required this.remote, required this.project});
  final RemoteTerminal remote;
  final String project;

  @override
  State<ChangesView> createState() => _ChangesViewState();
}

class _ChangesViewState extends State<ChangesView> with AutomaticKeepAliveClientMixin {
  late Future<(String, HostEvent_GitDiff)> _data;

  @override
  bool get wantKeepAlive => true;

  @override
  void initState() {
    super.initState();
    _load();
  }

  void _load() {
    _data = () async {
      // 两个请求依次发出，避免错误应答被张冠李戴
      final st = await widget.remote.gitStatus(widget.project);
      final df = await widget.remote.gitDiff(widget.project);
      return (st, df);
    }();
  }

  @override
  Widget build(BuildContext context) {
    super.build(context);
    return FutureBuilder<(String, HostEvent_GitDiff)>(
      future: _data,
      builder: (_, snap) {
        if (snap.connectionState != ConnectionState.done) return const Center(child: CircularProgressIndicator());
        if (snap.hasError) {
          return Center(
            child: Padding(
              padding: const EdgeInsets.all(24),
              child: Column(
                mainAxisSize: MainAxisSize.min,
                children: [
                  Text('${snap.error}', textAlign: TextAlign.center),
                  const SizedBox(height: 12),
                  OutlinedButton(
                    onPressed: () => setState(_load),
                    child: Text(tr('重试', 'Retry')),
                  ),
                ],
              ),
            ),
          );
        }
        final (status, diff) = snap.data!;
        return RefreshIndicator(
          onRefresh: () async {
            setState(_load);
            await _data;
          },
          child: ListView(padding: const EdgeInsets.all(8), children: [
            SelectableText(status.isEmpty ? tr('没有改动', 'No changes') : status, style: const TextStyle(fontFamily: 'monospace', fontSize: 13, color: Colors.lightGreenAccent)),
            const Divider(height: 24),
            if (diff.text.isEmpty)
              Text(diff.truncated ? tr('改动的文件太多，宿主机没有给出 diff 正文；请缩小到单个文件', 'Too many changed files, so the host sent no diff; narrow it to a single file') : tr('没有已跟踪文件的改动', 'No changes in tracked files'), style: diff.truncated ? const TextStyle(color: Colors.orangeAccent) : null)
            else
              DiffText(diff.text),
            if (diff.truncated) Padding(padding: EdgeInsets.only(top: 8), child: Text(tr('… diff 过长，已截断', '… diff too long, truncated'), style: TextStyle(color: Colors.orangeAccent))),
          ]),
        );
      },
    );
  }
}

/// 带颜色的 unified diff。
class DiffText extends StatelessWidget {
  const DiffText(this.text, {super.key});
  final String text;

  Color? _color(String l) {
    if (l.startsWith('+++') || l.startsWith('---') || l.startsWith('diff ') || l.startsWith('index ')) return Colors.grey.shade400;
    if (l.startsWith('@@')) return Colors.cyanAccent;
    if (l.startsWith('+')) return Colors.lightGreenAccent;
    if (l.startsWith('-')) return Colors.redAccent.shade100;
    return null;
  }

  @override
  Widget build(BuildContext context) {
    return SingleChildScrollView(
      scrollDirection: Axis.horizontal,
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          for (final l in text.split('\n'))
            Text(l.isEmpty ? ' ' : l, style: TextStyle(fontFamily: 'monospace', fontSize: 12.5, height: 1.3, color: _color(l), fontWeight: l.startsWith('diff ') ? FontWeight.bold : null)),
        ],
      ),
    );
  }
}
