import 'dart:typed_data';

import 'package:flutter/material.dart';
import 'package:pdfrx/pdfrx.dart';

import 'remote_terminal.dart';
import 'i18n.dart';

bool isPdfName(String name) => name.toLowerCase().endsWith('.pdf');

/// PDF 阅读：从宿主机分块读出整个文件，在手机上渲染。只读。
class PdfPage extends StatefulWidget {
  const PdfPage({
    super.key,
    required this.remote,
    required this.project,
    required this.path,
    this.viewer = _viewer,
  });
  final RemoteTerminal remote;
  final String project;
  final String path;

  /// 测试环境没有 PDFium 原生库，换掉渲染部件。
  final Widget Function(Uint8List data, String name) viewer;

  static Widget _viewer(Uint8List data, String name) => PdfViewer.data(
    data,
    sourceName: name,
    params: PdfViewerParams(
      loadingBannerBuilder: (_, _, _) =>
          const Center(child: CircularProgressIndicator()),
      errorBannerBuilder: (_, error, _, _) => Center(
        child: Padding(
          padding: const EdgeInsets.all(24),
          child: Text(tr('无法打开这个 PDF（可能已损坏或设了密码）\n$error', 'Cannot open this PDF (it may be damaged or password-protected)\n$error')),
        ),
      ),
    ),
  );

  @override
  State<PdfPage> createState() => _PdfPageState();
}

class _PdfPageState extends State<PdfPage> {
  Uint8List? _data;
  String? _error;
  int _got = 0;
  int _total = 0;

  @override
  void initState() {
    super.initState();
    _load();
  }

  Future<void> _load() async {
    try {
      final data = await widget.remote.readBytes(
        widget.project,
        widget.path,
        cancelled: () => !mounted,
        onProgress: (got, total) {
          if (!mounted) return;
          setState(() {
            _got = got;
            _total = total;
          });
        },
      );
      if (mounted) setState(() => _data = data);
    } on CancelledRequest {
      // 页面已经退出
    } catch (e) {
      if (mounted) setState(() => _error = shortError(e));
    }
  }

  void _retry() {
    setState(() {
      _error = null;
      _got = _total = 0;
    });
    _load();
  }

  Widget _body(String name) {
    final error = _error;
    if (error != null) {
      return Center(
        child: Padding(
          padding: const EdgeInsets.all(24),
          child: Column(
            mainAxisSize: MainAxisSize.min,
            children: [
              Text(error, textAlign: TextAlign.center),
              const SizedBox(height: 12),
              FilledButton(onPressed: _retry, child: Text(tr('重试', 'Retry'))),
            ],
          ),
        ),
      );
    }
    final data = _data;
    if (data != null) return widget.viewer(data, name);
    return Center(
      child: Column(
        mainAxisSize: MainAxisSize.min,
        children: [
          CircularProgressIndicator(value: _total > 0 ? _got / _total : null),
          const SizedBox(height: 12),
          Text(_total > 0 ? tr('已读取 ${_size(_got)} / ${_size(_total)}', 'Read ${_size(_got)} / ${_size(_total)}') : tr('正在读取…', 'Loading…')),
        ],
      ),
    );
  }

  String _size(int n) => n < 1024 * 1024
      ? '${(n / 1024).ceil()} KB'
      : '${(n / 1024 / 1024).toStringAsFixed(1)} MB';

  @override
  Widget build(BuildContext context) {
    final name = widget.path.split('/').last;
    return Scaffold(
      appBar: AppBar(title: Text(name, overflow: TextOverflow.ellipsis)),
      body: _body(name),
    );
  }
}
