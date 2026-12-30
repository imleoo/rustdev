import 'package:flutter/material.dart';

import 'i18n.dart';

/// 语言名用它自己的文字写，选错了也认得回来。
String languageName(AppLanguage l) => switch (l) {
      AppLanguage.system => tr('跟随系统', 'System default'),
      AppLanguage.zh => '中文',
      AppLanguage.en => 'English',
    };

Future<void> showLanguageDialog(BuildContext context) async {
  final picked = await showDialog<AppLanguage>(
    context: context,
    builder: (ctx) => SimpleDialog(
      title: const Text('语言 / Language'),
      children: [
        for (final l in AppLanguage.values)
          ListTile(
            title: Text(languageName(l)),
            trailing: l == appLanguage.value ? const Icon(Icons.check) : null,
            onTap: () => Navigator.of(ctx).pop(l),
          ),
      ],
    ),
  );
  if (picked != null) await setLanguage(picked);
}
