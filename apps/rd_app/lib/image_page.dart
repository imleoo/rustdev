import 'dart:typed_data';

import 'package:flutter/material.dart';

import 'remote_terminal.dart';
import 'i18n.dart';

/// 手机端能直接解码的位图格式。SVG 需要额外渲染库，暂不支持。
bool isImageName(String name) {
  final n = name.toLowerCase();
  return n.endsWith('.png') ||
      n.endsWith('.jpg') ||
      n.endsWith('.jpeg') ||
      n.endsWith('.gif') ||
      n.endsWith('.webp') ||
      n.endsWith('.bmp');
}

/// 把 Markdown 里的图片地址解析成项目内相对路径。
///
/// 只接受相对地址：带协议/主机的网络地址不加载（避免泄露阅读行为），
/// 绝对路径和用 `..` 跳出项目根的地址返回 null。
String? resolveMarkdownImagePath(String documentPath, Uri uri) {
  if (uri.hasScheme || uri.hasAuthority) return null;
  final raw = uri.path;
  if (raw.isEmpty || raw.startsWith('/') || raw.contains('\\')) return null;
  final parts = documentPath.split('/')..removeLast();
  for (final segment in uri.pathSegments) {
    if (segment.contains('\\')) return null;
    if (segment.isEmpty || segment == '.') continue;
    if (segment == '..') {
      if (parts.isEmpty) return null;
      parts.removeLast();
    } else {
      parts.add(segment);
    }
  }
  return parts.isEmpty ? null : parts.join('/');
}

/// 图片预览：从宿主机分块读出整个文件，在手机上渲染。只读，支持双指缩放。
class ImagePage extends StatefulWidget {
  const ImagePage({
    super.key,
    required this.remote,
    required this.project,
    required this.path,
  });
  final RemoteTerminal remote;
  final String project;
  final String path;

  @override
  State<ImagePage> createState() => _ImagePageState();
}

class _ImagePageState extends State<ImagePage> {
  final _transform = TransformationController();
  Uint8List? _data;
  String? _error;
  int _got = 0;
  int _total = 0;

  @override
  void dispose() {
    _transform.dispose();
    super.dispose();
  }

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

  Widget _body() {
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
    if (data != null) {
      return ColoredBox(
        color: Colors.grey.shade900,
        child: GestureDetector(
          onDoubleTapDown: (details) {
            final cur = _transform.value.getMaxScaleOnAxis();
            if (cur > 1.2) {
              _transform.value = Matrix4.identity();
            } else {
              final p = details.localPosition;
              const s = 2.5;
              _transform.value = Matrix4.identity()
                ..translateByDouble(-p.dx * (s - 1), -p.dy * (s - 1), 0, 1)
                ..scaleByDouble(s, s, 1, 1);
            }
          },
          onDoubleTap: () {},
          child: InteractiveViewer(
            transformationController: _transform,
            minScale: 0.5,
            maxScale: 8,
            child: Image.memory(
              data,
              fit: BoxFit.contain,
              errorBuilder: (_, error, _) => Center(
                child: Padding(
                  padding: const EdgeInsets.all(24),
                  child: Text(tr('无法打开这张图片（文件可能已损坏或不是支持的格式）\n$error', 'Cannot open this image (it may be damaged or in an unsupported format)\n$error'), textAlign: TextAlign.center),
                ),
              ),
            ),
          ),
        ),
      );
    }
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
      body: _body(),
    );
  }
}
