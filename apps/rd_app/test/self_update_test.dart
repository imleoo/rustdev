import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:rd_app/self_update.dart';
import 'package:rd_app/src/rust/api/update.dart';

const _new = DownloadedUpdate(version: '9.9.9', path: '/cache/update/app.apk');

Future<void> _pump(WidgetTester tester, SelfUpdate update) => tester.pumpWidget(
      MaterialApp(navigatorKey: update.navigatorKey, home: const Scaffold()),
    );

void main() {
  testWidgets('下载好后询问，点安装才调安装器', (tester) async {
    final installed = <String>[];
    final update = SelfUpdate(
      enabled: true,
      fetch: () async => _new,
      install: (p) async {
        installed.add(p);
        return null;
      },
    );
    await _pump(tester, update);
    update.checkInBackground();
    await tester.pumpAndSettle();
    expect(find.textContaining('9.9.9'), findsOneWidget);
    expect(installed, isEmpty);
    await tester.tap(find.text('安装'));
    await tester.pumpAndSettle();
    expect(installed, [_new.path]);
  });

  testWidgets('点稍后不安装，间隔内不再打扰', (tester) async {
    var fetched = 0;
    final update = SelfUpdate(
      enabled: true,
      fetch: () async {
        fetched++;
        return _new;
      },
      install: (_) async => fail('不应安装'),
    );
    await _pump(tester, update);
    update.checkInBackground();
    await tester.pumpAndSettle();
    await tester.tap(find.text('稍后'));
    await tester.pumpAndSettle();
    await update.checkInBackground();
    await tester.pumpAndSettle();
    expect(fetched, 1);
    expect(find.byType(AlertDialog), findsNothing);
  });

  testWidgets('没有权限时给出下一步', (tester) async {
    final update = SelfUpdate(
      enabled: true,
      fetch: () async => _new,
      install: (_) async => 'need_permission',
    );
    await _pump(tester, update);
    update.checkInBackground();
    await tester.pumpAndSettle();
    await tester.tap(find.text('安装'));
    await tester.pumpAndSettle();
    expect(find.textContaining('允许 RustDev 安装应用'), findsOneWidget);
  });

  testWidgets('后台检查失败不弹任何东西；没启用时不检查', (tester) async {
    final broken = SelfUpdate(enabled: true, fetch: () async => throw 'offline');
    await _pump(tester, broken);
    await broken.checkInBackground();
    await tester.pumpAndSettle();
    expect(find.byType(AlertDialog), findsNothing);

    final off = SelfUpdate(enabled: false, fetch: () async => fail('不应请求'));
    await off.checkInBackground();
  });
}
