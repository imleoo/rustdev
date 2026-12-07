import 'dart:async';
import 'dart:convert';

import 'package:flutter/material.dart';
import 'package:flutter_markdown_plus/flutter_markdown_plus.dart';
import 'package:markdown/markdown.dart' as md;

import 'remote_terminal.dart';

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
  String? _loadError;
  /// 只读的原因：被截断、不是 UTF-8 等。为空表示可编辑。
  String? _readOnlyReason;

  bool get _dirty => _text.text != _saved;
  String get _name => widget.path.split('/').last;

  @override
  void initState() {
    super.initState();
    _text.addListener(_onChanged);
    _load();
  }

  @override
  void dispose() {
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
          _loadError = '这不是文本文件（${f.size} 字节）';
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
        reason = '文件不是 UTF-8 编码，只能查看';
      }
      if (f.truncated) reason = '文件有 ${f.size} 字节，超过 1 MB，只显示开头，只能查看';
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
    try {
      var base = _rev;
      if (overwrite) {
        // 明确选择覆盖：先取宿主机当前版本号，再带着它写入
        base = (await widget.remote.readFile(widget.project, widget.path)).rev;
      }
      final w = await widget.remote.writeFile(widget.project, widget.path, utf8.encode(text), base);
      if (!mounted) return;
      setState(() {
        _rev = w.rev;
        _saved = text;
      });
      ScaffoldMessenger.of(context).showSnackBar(SnackBar(content: Text('已保存（${w.size} 字节）'), duration: const Duration(seconds: 2)));
    } catch (e) {
      if (!mounted) return;
      final msg = '$e';
      if (msg.startsWith('conflict')) {
        // 不能在这里弹对话框：此时 _saving 还是 true，用户选“覆盖保存”后再调 _save 会被开头的检查直接挡回去
        conflict = true;
      } else {
        ScaffoldMessenger.of(context).showSnackBar(SnackBar(content: Text('保存失败：$msg'), duration: const Duration(seconds: 6)));
      }
    } finally {
      if (mounted) setState(() => _saving = false);
    }
    if (conflict && mounted) await _onConflict();
  }

  Future<void> _onConflict() async {
    final choice = await showDialog<String>(
      context: context,
      builder: (ctx) => AlertDialog(
        scrollable: true,
        title: const Text('宿主机上的文件已被改动'),
        content: const Text('你打开这个文件之后，它在宿主机上又被修改过。\n\n• 载入新版本：放弃你在这里的修改\n• 覆盖保存：用你现在的内容盖掉宿主机上的新改动'),
        actions: [
          TextButton(onPressed: () => Navigator.pop(ctx, 'cancel'), child: const Text('取消')),
          TextButton(onPressed: () => Navigator.pop(ctx, 'reload'), child: const Text('载入新版本')),
          TextButton(onPressed: () => Navigator.pop(ctx, 'overwrite'), child: const Text('覆盖保存', style: TextStyle(color: Colors.redAccent))),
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
        title: const Text('有未保存的修改'),
        content: const Text('现在离开会丢掉这些修改。'),
        actions: [
          TextButton(onPressed: () => Navigator.pop(ctx, false), child: const Text('继续编辑')),
          TextButton(onPressed: () => Navigator.pop(ctx, true), child: const Text('放弃修改', style: TextStyle(color: Colors.redAccent))),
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
          // 不加载任何图片：远程地址会泄露阅读行为，相对路径在手机上也取不到
          imageBuilder: (uri, title, alt) => Container(
            padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 4),
            decoration: BoxDecoration(border: Border.all(color: Colors.grey), borderRadius: BorderRadius.circular(4)),
            child: Row(mainAxisSize: MainAxisSize.min, children: [
              const Icon(Icons.image_not_supported_outlined, size: 16),
              const SizedBox(width: 6),
              Flexible(child: Text(alt == null || alt.isEmpty ? '图片（不加载）' : '图片：$alt（不加载）', style: const TextStyle(fontSize: 12))),
            ]),
          ),
          // 不直接打开链接，只显示出来，避免误点跳到别处
          onTapLink: (text, href, title) {
            if (href == null) return;
            ScaffoldMessenger.of(context).showSnackBar(SnackBar(content: Text('链接：$href'), duration: const Duration(seconds: 4)));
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
        if (await _confirmDiscard() && context.mounted) Navigator.of(context).pop();
      },
      child: LayoutBuilder(builder: (context, c) {
        final wide = c.maxWidth >= 840;
        final actions = [
          IconButton(tooltip: '重新载入', icon: const Icon(Icons.refresh), onPressed: _loading || _saving ? null : _reload),
          if (_readOnlyReason == null)
            Padding(
              padding: const EdgeInsets.only(right: 8),
              child: FilledButton.icon(
                onPressed: _dirty && !_saving && !_loading ? _save : null,
                icon: _saving ? const SizedBox(width: 16, height: 16, child: CircularProgressIndicator(strokeWidth: 2)) : const Icon(Icons.save, size: 18),
                label: const Text('保存'),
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
            appBar: AppBar(title: title, actions: actions, bottom: const TabBar(tabs: [Tab(text: '预览'), Tab(text: '源码')])),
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
