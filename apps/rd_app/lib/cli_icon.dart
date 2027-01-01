import 'package:flutter/material.dart';

import 'theme.dart';

/// 和桌面端同一批厂商官方图标（商标归各自所有）。会话名就是宿主机上启动的工具名。
const _aiTools = {'claude', 'codex', 'agy', 'codebuddy'};

/// AI CLI 会话画它的 logo；shell 和配置里自定义的工具画终端图标。
class CliIcon extends StatelessWidget {
  const CliIcon(this.tool, {super.key, this.size = 18});
  final String tool;
  final double size;

  @override
  Widget build(BuildContext context) => _aiTools.contains(tool)
      ? Image.asset('assets/cli/$tool.png', width: size, height: size, filterQuality: FilterQuality.medium, semanticLabel: tool)
      : Icon(Icons.terminal, size: size, color: AppColors.muted);
}
