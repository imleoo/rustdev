// 终端页与会话切换状态机的衔接：失败只认领自己的、被别的页面压住时不误弹、输入丢弃要提示。
import 'dart:convert';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:rd_app/clipboard_image.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:xterm/xterm.dart';
import 'package:rd_app/remote_terminal.dart';
import 'package:rd_app/terminal_page.dart';
import 'package:shared_preferences/shared_preferences.dart';

import 'remote_terminal_test.dart' show FakeNet, attached, params, snapshot;
import 'package:rd_app/src/rust/api/client.dart';

void main() {
  late FakeNet net;
  late RemoteTerminal r;

  setUp(() {
    SharedPreferences.setMockInitialValues({});
    net = FakeNet();
    r = RemoteTerminal(params: params, connector: net.connect);
  });

  /// 首页（相当于会话列表）；点“进入”后像真实流程一样先发起挂接，再打开终端页。
  Future<void> openFrom(WidgetTester t, {required int attach}) async {
    await r.connect();
    await t.pumpWidget(MaterialApp(
      home: Builder(
        builder: (ctx) => Scaffold(
          body: TextButton(
            onPressed: () {
              r.attach(attach);
              Navigator.of(ctx).push(MaterialPageRoute<void>(builder: (_) => TerminalPage(remote: r, title: 'shell', tool: 'shell')));
            },
            child: const Text('进入'),
          ),
        ),
      ),
    ));
    await t.tap(find.text('进入'));
    await t.pump(); // 页面建好
    await t.pump(const Duration(milliseconds: 400));
  }

  /// 终端页还在不在页面栈里（比按首页按钮能不能点更可靠：提示条可能盖住按钮）。
  bool onHome(WidgetTester t) => find.byType(TerminalPage, skipOffstage: false).evaluate().isEmpty;

  Future<void> finish(WidgetTester t) async {
    r.close();
    await t.pump(const Duration(seconds: 1));
  }

  testWidgets('宿主机拒绝挂接：提示原因并回到列表', (t) async {
    await openFrom(t, attach: 9);
    expect(onHome(t), isFalse);
    net.current.emit(const HostEvent.switchFailed(message: 'no such session'));
    await t.pumpAndSettle();
    expect(find.textContaining('无法进入会话：no such session'), findsOneWidget);
    expect(onHome(t), isTrue, reason: '没有可输入的会话，不停留在终端页');
    await finish(t);
  });

  testWidgets('挂接成功：页面留着，输入带着会话号发出去', (t) async {
    await openFrom(t, attach: 3);
    net.current.emit(attached(3));
    await t.pump();
    net.current.emit(snapshot());
    await t.pump();
    r.terminal.onOutput!('a');
    expect(net.current.inputs.single.$1, 3);
    expect(onHome(t), isFalse);
    await finish(t);
  });

  testWidgets('失败发生时终端页上面还压着别的页面：不误关别的页面，等回到最上层再退出（R8-03）', (t) async {
    await openFrom(t, attach: 9);
    // 终端页上面再压一个页面（相当于点开了项目文件）
    final nav = t.state<NavigatorState>(find.byType(Navigator).first);
    nav.push(MaterialPageRoute<void>(builder: (_) => const Scaffold(body: Text('文件页'))));
    await t.pumpAndSettle();
    expect(find.text('文件页'), findsOneWidget);
    net.current.emit(const HostEvent.switchFailed(message: 'no such session'));
    await t.pumpAndSettle();
    expect(find.text('文件页'), findsOneWidget, reason: '压在上面的页面不能被误关');
    expect(find.byType(TerminalPage, skipOffstage: false), findsOneWidget, reason: '终端页暂时还在（被压在下面）');
    nav.pop(); // 关掉文件页，终端页重新成为最上层
    await t.pumpAndSettle();
    expect(onHome(t), isTrue, reason: '回到最上层后补做退出');
    await finish(t);
  });

  testWidgets('长按选字后能复制；没写过的单元格复制成空格', (t) async {
    final copied = <String>[];
    t.binding.defaultBinaryMessenger.setMockMethodCallHandler(SystemChannels.platform, (call) async {
      if (call.method == 'Clipboard.setData') copied.add((call.arguments as Map)['text'] as String);
      return null;
    });
    await openFrom(t, attach: 3);
    net.current.emit(attached(3));
    await t.pump();
    net.current.emit(snapshot());
    await t.pump();
    // 用光标右移代替空格，是 TUI 程序的常见写法
    r.terminal.write('\x1b[2J\x1b[Hhello\x1b[1Cworld');
    await t.pump();
    final view = t.getTopLeft(find.byType(TerminalView));
    await t.longPressAt(view + const Offset(8, 6));
    await t.pump();
    await t.tap(find.text('复制'));
    await t.pump();
    expect(copied, ['hello']);
    expect(find.text('复制'), findsNothing, reason: '复制完收起操作条');

    await t.longPressAt(view + const Offset(8, 6));
    await t.pump();
    await t.tap(find.text('全文选择'));
    await t.pumpAndSettle();
    await t.tap(find.text('复制全部'));
    await t.pump();
    expect(copied.last, 'hello world');
    await finish(t);
  });

  testWidgets('从相册传图：路径按光标位置填进撰写栏，不自动发送', (t) async {
    ClipboardImage.picker = () async => Uint8List.fromList([1, 2, 3]);
    addTearDown(() => ClipboardImage.picker = null);
    await openFrom(t, attach: 3);
    net.current.emit(attached(3));
    net.current.emit(snapshot());
    await t.pump();
    await t.tap(find.byTooltip('展开撰写栏'));
    await t.pump();
    await t.enterText(find.byType(TextField), '看一下');
    await t.tap(find.byTooltip('从相册上传图片'));
    await t.pump();
    expect(net.current.uploads.single.$2, [1, 2, 3]);
    net.current.emit(HostEvent.imageUploaded(id: net.current.uploads.single.$1, path: r'C:\Users\A B\img-1.png'));
    await t.pump();
    await t.pump(const Duration(milliseconds: 500));
    expect(t.widget<TextField>(find.byType(TextField)).controller!.text, r'看一下 "C:\Users\A B\img-1.png" ');
    expect(net.current.inputs, isEmpty, reason: '由用户补充文字后自己发送');
    await finish(t);
  });

  testWidgets('不属于这一页的失败：不会把一个新打开的终端页关掉', (t) async {
    await r.connect();
    // 先有一次失败的挂接（op1），之后才为新的请求打开终端页
    r.attach(1);
    await t.pump();
    net.current.emit(const HostEvent.switchFailed(message: 'old failure'));
    await t.pump();
    expect(r.flowFailures.value, 1);
    await t.pumpWidget(MaterialApp(
      home: Builder(
        builder: (ctx) => Scaffold(
          body: TextButton(
            onPressed: () {
              r.attach(2);
              Navigator.of(ctx).push(MaterialPageRoute<void>(builder: (_) => TerminalPage(remote: r, title: 'shell', tool: 'shell')));
            },
            child: const Text('进入'),
          ),
        ),
      ),
    ));
    await t.tap(find.text('进入'));
    await t.pumpAndSettle();
    expect(onHome(t), isFalse, reason: '旧请求的失败不属于这一页');
    expect(find.textContaining('old failure'), findsNothing);
    await finish(t);
  });

  testWidgets('没挂接上时敲键盘：提示这次输入没有发送，不缓存后补发', (t) async {
    await openFrom(t, attach: 4);
    r.terminal.onOutput!('x');
    await t.pump();
    expect(r.inputDropped.value, 1);
    expect(find.text('连接中断，这次输入没有发送'), findsWidgets, reason: '提示出现（路由切换期间新旧 Scaffold 可能各显示一份）');
    expect(net.current.inputs, isEmpty);
    // 之后挂接成功，之前丢弃的输入不会补发
    net.current.emit(attached(4));
    await t.pump();
    net.current.emit(snapshot());
    await t.pump();
    expect(net.current.inputs, isEmpty);
    await finish(t);
  });

  testWidgets('撰写栏：程序开启了 bracketed paste 时整段一次写入（包裹 + 回车），快捷键栏仍在', (t) async {
    await openFrom(t, attach: 5);
    net.current.emit(attached(5));
    await t.pump();
    net.current.emit(snapshot());
    await t.pump();
    // 程序声明支持 bracketed paste（DECSET 2004）
    r.terminal.write('\x1B[?2004h');
    expect(r.terminal.bracketedPasteMode, isTrue);

    // 快捷按键栏原样保留：撰写栏加进来不拿掉它
    expect(find.text('Esc'), findsOneWidget);
    expect(find.text('Ctrl'), findsOneWidget);
    expect(find.text('Enter'), findsOneWidget);

    // 展开撰写栏
    await t.tap(find.byTooltip('展开撰写栏'));
    await t.pump();
    expect(find.text('发送'), findsOneWidget);

    // 写多行文本并发送
    await t.enterText(find.byType(TextField), '第一行\n第二行');
    await t.tap(find.text('发送'));
    await t.pump();

    // 整段一次写入：一次 input 调用，内容含 bracketed paste 序列与结尾回车
    expect(net.current.inputs.length, 1, reason: '整段一次写入，不能拆成多次');
    final bytes = net.current.inputs.single.$2;
    final text = const Utf8Decoder(allowMalformed: true).convert(bytes);
    expect(text, contains('\x1B[200~'), reason: 'bracketed paste 开始序列');
    expect(text, contains('第一行\n第二行'), reason: '多行原样保留');
    expect(text, endsWith('\x1B[201~\r'), reason: '结束序列后跟回车');
    expect(net.current.inputs.single.$1, 5);
    await finish(t);
  });

  testWidgets('撰写栏：程序没开 bracketed paste 时不发转义序列，多行用回车分行', (t) async {
    await openFrom(t, attach: 5);
    net.current.emit(attached(5));
    await t.pump();
    net.current.emit(snapshot());
    await t.pump();
    expect(r.terminal.bracketedPasteMode, isFalse);

    await t.tap(find.byTooltip('展开撰写栏'));
    await t.pump();
    await t.enterText(find.byType(TextField), '第一行\n第二行');
    await t.tap(find.text('发送'));
    await t.pump();

    expect(net.current.inputs.length, 1);
    final text = const Utf8Decoder(allowMalformed: true).convert(net.current.inputs.single.$2);
    expect(text, '第一行\r第二行\r', reason: '不认识 bracketed paste 的程序会把 ^[[200~ 当输入显示出来');
    await finish(t);
  });

  testWidgets('快捷键栏顺序：Esc、Tab、方向键、/、回车、翻页在前，CLI 相关按键在后', (t) async {
    await openFrom(t, attach: 5);
    const order = ['Esc', 'Tab', '↑', '↓', '←', '→', '/', 'Enter', 'PgUp', 'PgDn', 'Ctrl', '^C', '^D', 'y', 'n', '-', '|', '~'];
    final xs = [for (final label in order) t.getTopLeft(find.text(label)).dx];
    expect(xs, [...xs]..sort(), reason: '从左到右应与约定顺序一致');
    await finish(t);
  });
}
