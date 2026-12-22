// 设备密钥的三条路径：新装、从旧版明文文件迁移、已经在安全存储里；以及每一步失败时不丢身份。
import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:rd_app/app_env.dart';

import 'fake_vault.dart';

final keyA = '${'a1' * 32}\n${'b2' * 32}\n';
final keyFile = '${'c3' * 32}\n${'d4' * 32}\n';

void main() {
  late Directory dir;
  late String keyPath;
  late MemoryVault vault;
  var generated = 0;

  AppEnv env({MemoryVault? v}) => AppEnv(
        server: 'wss://host/ws',
        pin: '',
        keyPath: keyPath,
        deviceName: 'phone',
        vault: v ?? vault,
        generateKey: () {
          generated++;
          return keyA;
        },
      );

  setUp(() {
    dir = Directory.systemTemp.createTempSync('rd-device-key-');
    keyPath = '${dir.path}/device.key';
    vault = MemoryVault();
    generated = 0;
  });
  tearDown(() => dir.deleteSync(recursive: true));

  test('新装：生成一次、存进安全存储；重启（新的 AppEnv）拿到同一把，不再生成', () async {
    final first = env();
    await first.ensureDeviceKey();
    expect(first.account.deviceKeyHex, keyA);
    expect(vault.data[keyPath], keyA);
    expect(File(keyPath).existsSync(), isFalse, reason: '新装机不该留下明文文件');

    final second = env(); // 进程重启
    await second.ensureDeviceKey();
    expect(second.account.deviceKeyHex, keyA);
    expect(generated, 1);
  });

  test('从旧版明文文件迁移：内容进安全存储，回读一致后才删文件；第二次启动仍是同一把', () async {
    File(keyPath).writeAsStringSync(keyFile);
    final first = env();
    await first.ensureDeviceKey();
    expect(first.account.deviceKeyHex, keyFile);
    expect(vault.data[keyPath], keyFile);
    expect(File(keyPath).existsSync(), isFalse);

    final second = env();
    await second.ensureDeviceKey();
    expect(second.account.deviceKeyHex, keyFile, reason: '迁移之后的下一次启动必须还是同一个设备');
    expect(generated, 0);
  });

  test('安全存储里已有：直接用，不生成、不碰明文文件', () async {
    vault.data[keyPath] = keyA;
    File(keyPath).writeAsStringSync(keyFile);
    final e = env();
    await e.ensureDeviceKey();
    expect(e.account.deviceKeyHex, keyA);
    expect(File(keyPath).existsSync(), isTrue);
    expect(generated, 0);
  });

  test('迁移时写不进安全存储：保留明文文件，这把密钥照常使用', () async {
    File(keyPath).writeAsStringSync(keyFile);
    vault.failWrite = 'keystore unavailable';
    final e = env();
    await e.ensureDeviceKey();
    expect(e.account.deviceKeyHex, keyFile);
    expect(File(keyPath).existsSync(), isTrue, reason: '没存下来就不能删原件');
  });

  test('迁移时回读和写入的不一致：保留明文文件', () async {
    File(keyPath).writeAsStringSync(keyFile);
    vault.corrupt = (c) => '${c}x';
    final e = env();
    await e.ensureDeviceKey();
    expect(File(keyPath).existsSync(), isTrue);
    expect(e.account.deviceKeyHex, keyFile);
  });

  test('新装但写不进安全存储：报错，不使用没存下来的身份', () async {
    vault.failWrite = 'keystore unavailable';
    final e = env();
    await expectLater(e.ensureDeviceKey(), throwsA(contains('无法写入安全存储')));
    expect(() => e.account, throwsA(isA<StateError>()));
  });

  test('读安全存储失败：报错，不生成新身份、不删明文文件', () async {
    File(keyPath).writeAsStringSync(keyFile);
    vault.failRead = 'Failed to unwrap key';
    final e = env();
    await expectLater(e.ensureDeviceKey(), throwsA(contains('没有改动任何数据')));
    expect(File(keyPath).existsSync(), isTrue);
    expect(generated, 0);
    expect(vault.writes, 0);
    // 故障恢复后重试可以成功（失败不会把“进行中”状态卡死）
    vault.failRead = null;
    await e.ensureDeviceKey();
    expect(e.account.deviceKeyHex, keyFile);
  });

  test('同时多处调用（首页、账号页、启动页）只做一次', () async {
    final e = env();
    await Future.wait([e.ensureDeviceKey(), e.ensureDeviceKey(), e.ensureDeviceKey()]);
    expect(generated, 1);
    expect(vault.writes, 1);
  });
}
