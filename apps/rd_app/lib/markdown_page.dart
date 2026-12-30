import 'dart:async';
import 'dart:convert';
import 'dart:typed_data';

import 'package:flutter/material.dart';
import 'package:flutter_markdown_plus/flutter_markdown_plus.dart';
import 'package:markdown/markdown.dart' as md;

import 'code_highlight.dart';
import 'image_page.dart';
import 'remote_terminal.dart';
import 'i18n.dart';

bool isMarkdownName(String name) {
  final n = name.toLowerCase();
  return n.endsWith('.md') || n.endsWith('.markdown');
}

/// Markdown 阅读与编辑：预览和源码两个视图，宽屏并排，窄屏用标签切换。
///
/// 保存时带上打开时拿到的版本号，宿主机上的文件在此之后被改过就拒绝，由用户决定载入新版本还是覆盖。
class MarkdownPage extends StatefulWidget {
  const MarkdownPage({super.key, required this.remote, required this.project, required this.path});
  final RemoteTerminal remote;
  final String project;
  final String path;

  @override
  State<MarkdownPage> createState() => _MarkdownPageState();
}

class _MarkdownPageState extends State<MarkdownPage> {
  final _text = TextEditingController();
  Timer? _debounce;
  String _preview = '';
  String _saved = '';
  String _rev = '';
  bool _loading = true;
  bool _saving = false;
  /// 用户已经确认放弃修改并退出：从这一刻起不再发起任何写入——退出动画期间页面还 mounted，
  /// 读回完成、或写请求在请求队列里排着时，不能靠 mounted 判断。
  bool _abandoned = false;
  /// 上一次保存超时、结果未知时发出的文本。迟到的回执会被丢弃，所以重试前要先读一遍宿主机上的内容再决定。
  String? _unknownText;
  String? _loadError;
  /// 只读的原因：被截断、不是 UTF-8 等。为空表示可编辑。
  String? _readOnlyReason;
  /// 预览里项目内本地图片的读取结果，按项目内路径缓存，避免每次重建预览都重新下载。
  final _imageCache = <String, Future<Uint8List>>{};

  /// 上次保存结果未知时也算有未保存的内容：此时即使改回了原文，也要留住保存按钮与退出提示。
  /// 保存还在途中同样算：此时把文字改回原文，迟到的写入仍会把已撤销的内容写到宿主机，不能当作干净而直接退出。
  bool get _dirty => _text.text != _saved || _unknownText != null || _saving;
  String get _name => widget.path.split('/').last;

  @override
  void initState() {
    super.initState();
    _text.addListener(_onChanged);
    _load();
  }

  @override
  void dispose() {
    _abandoned = true;
    _debounce?.cancel();
    _text.dispose();
    super.dispose();
  }

  void _onChanged() {
    // 输入时只刷新“未保存”标记；预览防抖，长文档逐字重排会卡
    setState(() {});
    _debounce?.cancel();
    _debounce = Timer(const Duration(milliseconds: 250), () {
      if (mounted) setState(() => _preview = _text.text);
    });
  }

  Future<void> _load() async {
    _unknownText = null; // 重新载入就以宿主机上的内容为准
    _imageCache.clear();
    setState(() {
      _loading = true;
      _loadError = null;
    });
    try {
      final f = await widget.remote.readFile(widget.project, widget.path);
      if (!mounted) return;
      if (f.binary) {
        setState(() {
          _loading = false;
          _loadError = tr('这不是文本文件（${f.size} 字节）', 'Not a text file (${f.size} bytes)');
        });
        return;
      }
      String? reason;
      String text;
      try {
        text = utf8.decode(f.data);
      } on FormatException {
        // 有损解码后再保存会改坏原文，所以只读
        text = const Utf8Decoder(allowMalformed: true).convert(f.data);
        reason = tr('文件不是 UTF-8 编码，只能查看', 'The file is not UTF-8; view only');
      }
      if (f.truncated) reason = tr('文件有 ${f.size} 字节，超过 1 MB，只显示开头，只能查看', 'The file is ${f.size} bytes, over 1 MB; only the beginning is shown, view only');
      _text.removeListener(_onChanged);
      _text.text = text;
      _text.addListener(_onChanged);
      setState(() {
        _saved = text;
        _preview = text;
        _rev = f.rev;
        _readOnlyReason = reason;
        _loading = false;
      });
    } catch (e) {
      if (!mounted) return;
      setState(() {
        _loading = false;
        _loadError = '$e';
      });
    }
  }

  Future<void> _save({bool overwrite = false}) async {
    if (_saving || _readOnlyReason != null) return;
    final text = _text.text;
    setState(() => _saving = true);
    var conflict = false;
    var verified = false; // 本次已经严格读回并校验过宿主机上的内容，base 就是它的版本
    try {
      var base = _rev;
      final unknown = _unknownText;
      if (unknown != null) {
        // 上次保存没等到回执：宿主机上可能已经写入了。先读回来对照，再决定基础版本
        final r = await widget.remote.readFile(widget.project, widget.path);
        // 读回期间用户可能已经放弃修改并退出了：不能再发起写入，否则会把用户明确放弃的内容写到宿主机
        if (!mounted || _abandoned) return;
        if (r.binary || r.truncated || r.rev.isEmpty) throw tr('无法确认保存结果：宿主机上的文件现在不是完整的文本', 'Cannot confirm the save: the file on the host is no longer complete text');
        final String remote;
        try {
          remote = utf8.decode(r.data); // 严格解码：有损解码会把不同内容看成相同
        } on FormatException {
          throw tr('无法确认保存结果：宿主机上的文件不是有效的 UTF-8', 'Cannot confirm the save: the file on the host is not valid UTF-8');
        }
        if (remote == unknown) {
          // 上次其实成功了
          _rev = r.rev;
          _saved = remote;
        } else if (remote != _saved && !overwrite) {
          throw tr('conflict: 宿主机上的文件在保存期间被改过', 'conflict: the file on the host changed while saving');
        }
        base = r.rev;
        verified = true;
        if (remote == text) {
          // 宿主机上已经就是要保存的内容（读回的结果为准，不是本地记录）
          _unknownText = null;
          _rev = r.rev;
          _saved = text;
          if (!mounted) return;
          setState(() {});
          ScaffoldMessenger.of(context).showSnackBar(SnackBar(content: Text(tr('已保存', 'Saved')), duration: Duration(seconds: 2)));
          return;
        }
      }
      if (overwrite && !verified) {
        // 明确选择覆盖：先取宿主机当前版本号，再带着它写入
        final cur = await widget.remote.readFile(widget.project, widget.path);
        if (!mounted || _abandoned) return; // 同上：读回期间用户已经放弃，不再写
        base = cur.rev;
      }
      final w = await widget.remote.writeFile(widget.project, widget.path, utf8.encode(text), base, cancelled: () => _abandoned || !mounted);
      if (!mounted) return;
      setState(() {
        _unknownText = null; // 真的写进去了，“结果未知”到此为止；写入失败时它保留，退出仍会提示
        _rev = w.rev;
        _saved = text;
      });
      ScaffoldMessenger.of(context).showSnackBar(SnackBar(content: Text(tr('已保存（${w.size} 字节）', 'Saved (${w.size} bytes)')), duration: const Duration(seconds: 2)));
    } catch (e) {
      if (!mounted || e is CancelledRequest) return; // 用户已经放弃：写入根本没有发出，没有失败可以报告
      final msg = '$e';
      if (msg.startsWith('conflict')) {
        // 不能在这里弹对话框：此时 _saving 还是 true，用户选“覆盖保存”后再调 _save 会被开头的检查直接挡回去
        conflict = true;
      } else {
        // 已经处于“结果未知”时，读回超时不能把记录改成这次还没发出的文本
        // 读回本身超时（还没验证过）时保持原记录；读回之后的写入超时，未知的就是这次发出的文本
        if (msg.contains(tr('没有应答', 'did not respond')) && (_unknownText == null || verified)) _unknownText = text;
        ScaffoldMessenger.of(context).showSnackBar(SnackBar(content: Text(tr('保存失败：$msg', 'Save failed: $msg')), duration: const Duration(seconds: 6)));
      }
    } finally {
      if (mounted) setState(() => _saving = false);
    }
    if (conflict && mounted && !_abandoned) await _onConflict();
  }

  Future<void> _onConflict() async {
    final choice = await showDialog<String>(
      context: context,
      builder: (ctx) => AlertDialog(
        scrollable: true,
        title: Text(tr('宿主机上的文件已被改动', 'The file changed on the host')),
        content: Text(tr('你打开这个文件之后，它在宿主机上又被修改过。\n\n• 载入新版本：放弃你在这里的修改\n• 覆盖保存：用你现在的内容盖掉宿主机上的新改动', 'The file was modified on the host after you opened it.\n\n• Load new version: discard your changes here\n• Overwrite: replace the newer changes on the host with yours')),
        actions: [
          TextButton(onPressed: () => Navigator.pop(ctx, 'cancel'), child: Text(tr('取消', 'Cancel'))),
          TextButton(onPressed: () => Navigator.pop(ctx, 'reload'), child: Text(tr('载入新版本', 'Load new version'))),
          TextButton(onPressed: () => Navigator.pop(ctx, 'overwrite'), child: Text(tr('覆盖保存', 'Overwrite'), style: TextStyle(color: Theme.of(ctx).colorScheme.error))),
        ],
      ),
    );
    if (!mounted) return;
    if (choice == 'reload') {
      await _load();
    } else if (choice == 'overwrite') {
      await _save(overwrite: true);
    }
  }

  Future<bool> _confirmDiscard() async {
    final ok = await showDialog<bool>(
      context: context,
      builder: (ctx) => AlertDialog(
        scrollable: true,
        title: Text(tr('有未保存的修改', 'Unsaved changes')),
        content: Text(tr('现在离开会丢掉这些修改。', 'Leaving now discards them.')),
        actions: [
          TextButton(onPressed: () => Navigator.pop(ctx, false), child: Text(tr('继续编辑', 'Keep editing'))),
          TextButton(onPressed: () => Navigator.pop(ctx, true), child: Text(tr('放弃修改', 'Discard'), style: TextStyle(color: Theme.of(ctx).colorScheme.error))),
        ],
      ),
    );
    return ok ?? false;
  }

  Future<void> _reload() async {
    if (_dirty && !await _confirmDiscard()) return;
    await _load();
  }

  Widget _banner(String text, Color color) =>
      Container(width: double.infinity, color: color, padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 8), child: Text(text));

  Widget _imagePlaceholder(String text, {IconData icon = Icons.image_not_supported_outlined}) => Container(
        padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 4),
        decoration: BoxDecoration(border: Border.all(color: Colors.grey), borderRadius: BorderRadius.circular(4)),
        child: Row(mainAxisSize: MainAxisSize.min, children: [
          Icon(icon, size: 16),
          const SizedBox(width: 6),
          Flexible(child: Text(text, style: const TextStyle(fontSize: 12))),
        ]),
      );

  Widget _markdownImage(Uri uri, String? alt) {
    final label = alt == null || alt.isEmpty ? tr('图片', 'Image') : tr('图片：$alt', 'Image: $alt');
    final path = resolveMarkdownImagePath(widget.path, uri);
    if (path == null) {
      final reason = uri.hasScheme || uri.hasAuthority ? tr('不加载', 'not loaded') : tr('不在项目内', 'outside the project');
      return _imagePlaceholder('$label（$reason）');
    }
    final future = _imageCache.putIfAbsent(
      path,
      () => widget.remote.readBytes(widget.project, path, cancelled: () => !mounted),
    );
    return FutureBuilder<Uint8List>(
      future: future,
      builder: (context, snap) {
        if (snap.hasError) return _imagePlaceholder(tr('$label 加载失败：${shortError(snap.error!)}', '$label failed to load: ${shortError(snap.error!)}'));
        final data = snap.data;
        if (data == null) return _imagePlaceholder(tr('$label 正在加载…', '$label loading…'), icon: Icons.image_outlined);
        return Padding(
          padding: const EdgeInsets.symmetric(vertical: 6),
          child: LayoutBuilder(
            builder: (context, c) => Image.memory(
              data,
              width: c.hasBoundedWidth ? c.maxWidth : null,
              fit: BoxFit.scaleDown,
              alignment: Alignment.centerLeft,
              errorBuilder: (_, error, _) => _imagePlaceholder(tr('$label 无法显示：$error', '$label cannot be shown: $error')),
            ),
          ),
        );
      },
    );
  }

  Widget _previewView() {
    final theme = Theme.of(context);
    final sheet = MarkdownStyleSheet.fromTheme(theme).copyWith(
      code: const TextStyle(fontFamily: 'monospace', fontSize: 13, backgroundColor: Color(0x33888888)),
      checkbox: TextStyle(color: theme.colorScheme.primary),
      codeblockPadding: const EdgeInsets.all(10),
      codeblockDecoration: BoxDecoration(color: const Color(0x33888888), borderRadius: BorderRadius.circular(6)),
      blockquoteDecoration: const BoxDecoration(border: Border(left: BorderSide(color: Colors.grey, width: 3))),
    );
    return SelectionArea(
      child: SingleChildScrollView(
        padding: const EdgeInsets.fromLTRB(16, 12, 16, 96),
        child: MarkdownBody(
          data: _preview,
          styleSheet: sheet,
          extensionSet: md.ExtensionSet.gitHubFlavored,
          builders: {'pre': CodeBlockBuilder(style: sheet.code, padding: sheet.codeblockPadding)},
          // 只加载当前项目内的相对路径图片；网络地址不加载，避免泄露阅读行为
          imageBuilder: (uri, title, alt) => _markdownImage(uri, alt),
          // 不直接打开链接，只显示出来，避免误点跳到别处
          onTapLink: (text, href, title) {
            if (href == null) return;
            ScaffoldMessenger.of(context).showSnackBar(SnackBar(content: Text(tr('链接：$href', 'Link: $href')), duration: const Duration(seconds: 4)));
          },
        ),
      ),
    );
  }

  Widget _sourceView() => TextField(
        controller: _text,
        readOnly: _readOnlyReason != null,
        maxLines: null,
        expands: true,
        textAlignVertical: TextAlignVertical.top,
        keyboardType: TextInputType.multiline,
        autocorrect: false,
        style: const TextStyle(fontFamily: 'monospace', fontSize: 14, height: 1.4),
        decoration: const InputDecoration(border: InputBorder.none, contentPadding: EdgeInsets.fromLTRB(12, 10, 12, 96)),
      );

  @override
  Widget build(BuildContext context) {
    return PopScope(
      canPop: !_dirty,
      onPopInvokedWithResult: (didPop, _) async {
        if (didPop) return;
        if (await _confirmDiscard() && context.mounted) {
          _abandoned = true; // 用户明确放弃：此刻起写入作废（包括正在读回、正在排队的）
          Navigator.of(context).pop();
        }
      },
      child: LayoutBuilder(builder: (context, c) {
        final wide = c.maxWidth >= 840;
        final actions = [
          IconButton(tooltip: tr('重新载入', 'Reload'), icon: const Icon(Icons.refresh), onPressed: _loading || _saving ? null : _reload),
          if (_readOnlyReason == null)
            Padding(
              padding: const EdgeInsets.only(right: 8),
              child: FilledButton.icon(
                onPressed: _dirty && !_saving && !_loading ? _save : null,
                icon: _saving ? const SizedBox(width: 16, height: 16, child: CircularProgressIndicator(strokeWidth: 2)) : const Icon(Icons.save, size: 18),
                label: Text(tr('保存', 'Save')),
              ),
            ),
        ];
        final title = Text(_dirty ? '$_name  ●' : _name, overflow: TextOverflow.ellipsis);
        if (_loading || _loadError != null) {
          return Scaffold(
            appBar: AppBar(title: title, actions: actions),
            body: Center(
              child: _loading
                  ? const CircularProgressIndicator()
                  : Padding(padding: const EdgeInsets.all(24), child: Text(_loadError!, textAlign: TextAlign.center)),
            ),
          );
        }
        final banner = _readOnlyReason == null ? null : _banner(_readOnlyReason!, Colors.orange.shade900);
        if (wide) {
          return Scaffold(
            appBar: AppBar(title: title, actions: actions),
            body: Column(children: [
              ?banner,
              Expanded(
                child: Row(children: [
                  Expanded(child: _sourceView()),
                  const VerticalDivider(width: 1),
                  Expanded(child: _previewView()),
                ]),
              ),
            ]),
          );
        }
        return DefaultTabController(
          length: 2,
          child: Scaffold(
            appBar: AppBar(title: title, actions: actions, bottom: TabBar(tabs: [Tab(text: tr('预览', 'Preview')), Tab(text: tr('源码', 'Source'))])),
            body: Column(children: [
              ?banner,
              Expanded(child: TabBarView(physics: const NeverScrollableScrollPhysics(), children: [_previewView(), _sourceView()])),
            ]),
          ),
        );
      }),
    );
  }
}
