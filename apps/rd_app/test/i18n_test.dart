import 'dart:io';

import 'package:flutter/material.dart' hide KeepAlive;
import 'package:flutter_test/flutter_test.dart';
import 'package:rd_app/i18n.dart';
import 'package:rd_app/keep_alive.dart';
import 'package:rd_app/main.dart';
import 'package:rd_app/remote_terminal.dart' show shortError;
import 'package:shared_preferences/shared_preferences.dart';

class _Page extends StatefulWidget {
  const _Page();
  @override
  State<_Page> createState() => _PageState();
}

class _PageState extends State<_Page> {
  int taps = 0;
  @override
  Widget build(BuildContext context) => Scaffold(
        body: TextButton(onPressed: () => setState(() => taps++), child: Text('${tr('宿主机', 'Host')} $taps')),
      );
}

void main() {
  tearDown(() {
    appLanguage.value = AppLanguage.zh;
    resolveLanguage();
  });

  testWidgets('切换语言后，底下的页面也跟着换，页面状态不丢', (t) async {
    SharedPreferences.setMockInitialValues({'language': 'zh'});
    await loadLanguage();
    await t.pumpWidget(const RustDevApp(home: _Page()));
    await t.tap(find.text('宿主机 0'));
    Navigator.of(t.element(find.byType(_Page))).push(MaterialPageRoute<void>(builder: (_) => const Scaffold()));
    await t.pumpAndSettle();

    await setLanguage(AppLanguage.en);
    await t.pumpAndSettle();

    expect(find.text('Host 1', skipOffstage: false), findsOneWidget);
    expect(find.text('宿主机 1', skipOffstage: false), findsNothing);
  });

  testWidgets('选择会保存；跟随系统时按系统语言', (t) async {
    SharedPreferences.setMockInitialValues({});
    t.platformDispatcher.localeTestValue = const Locale('en', 'US');
    addTearDown(t.platformDispatcher.clearLocaleTestValue);
    await loadLanguage();
    expect(isZh, isFalse);
    await setLanguage(AppLanguage.zh);
    appLanguage.value = AppLanguage.system;
    await loadLanguage();
    expect(isZh, isTrue);
  });

  testWidgets('切换语言时收掉旧语言的提示条', (t) async {
    SharedPreferences.setMockInitialValues({'language': 'zh'});
    await loadLanguage();
    await t.pumpWidget(const RustDevApp(home: _Page()));
    ScaffoldMessenger.of(t.element(find.byType(TextButton))).showSnackBar(const SnackBar(content: Text('旧提示')));
    await t.pumpAndSettle();
    await setLanguage(AppLanguage.en);
    await t.pumpAndSettle();
    expect(find.text('旧提示'), findsNothing);
  });

  test('版本不符的明文提示按界面语言改写', () {
    const raw = 'host refused: 协议版本不一致（宿主机 11.0，客户端 10.5），请把两端升级到同一大版本';
    expect(shortError(raw), raw);
    appLanguage.value = AppLanguage.en;
    resolveLanguage();
    expect(shortError(raw), 'host refused: Protocol version mismatch (host 11.0, this app 10.5); upgrade both to the same major version');
  });

  test('常驻通知只在有人持有时刷新', () async {
    final calls = <String>[];
    final keep = KeepAlive(invoke: (m) async => calls.add(m), supported: true);
    await keep.refresh();
    expect(calls, isEmpty);
    await keep.acquire(1);
    await keep.refresh();
    expect(calls, ['start', 'refresh']);
  });

  test('tr() 的英文参数里不留中文', () {
    final bad = <String>[];
    final call = RegExp(r"\btr\(\s*'(?:[^'\\]|\\.|\$\{[^}]*\})*',\s*'((?:[^'\\]|\\.|\$\{[^}]*\})*)'");
    for (final f in Directory('lib').listSync().whereType<File>().where((f) => f.path.endsWith('.dart'))) {
      for (final m in call.allMatches(f.readAsStringSync())) {
        if (RegExp(r'[一-鿿]').hasMatch(m[1]!)) bad.add('${f.path}: ${m[1]}');
      }
    }
    expect(bad, isEmpty);
  });
}
