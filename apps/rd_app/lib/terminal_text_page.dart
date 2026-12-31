import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import 'i18n.dart';

/// 终端内容的纯文本快照：用系统原生的选择手柄跨屏选字，终端继续输出也不会打断选择。
class TerminalTextPage extends StatelessWidget {
  const TerminalTextPage({super.key, required this.text});
  final String text;

  @override
  Widget build(BuildContext context) {
    return Scaffold(
      appBar: AppBar(
        title: Text(tr('选择文字', 'Select text')),
        actions: [
          TextButton(
            onPressed: text.isEmpty
                ? null
                : () async {
                    final messenger = ScaffoldMessenger.of(context);
                    await Clipboard.setData(ClipboardData(text: text));
                    messenger
                      ..hideCurrentSnackBar()
                      ..showSnackBar(SnackBar(content: Text(tr('已复制全部内容', 'Copied everything'))));
                  },
            child: Text(tr('复制全部', 'Copy all')),
          ),
        ],
      ),
      // reverse：打开时停在最新的内容上
      body: SafeArea(
        child: Align(
          alignment: Alignment.topLeft,
          child: SingleChildScrollView(
            reverse: true,
            padding: const EdgeInsets.all(12),
            child: SelectableText(
              text.isEmpty ? tr('终端里还没有内容', 'Nothing in the terminal yet') : text,
              style: const TextStyle(fontFamily: 'monospace', fontSize: 13, height: 1.4),
            ),
          ),
        ),
      ),
    );
  }
}
