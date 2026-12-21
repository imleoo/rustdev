import 'package:flutter_test/flutter_test.dart';
import 'package:rd_app/app_env.dart';
import 'package:rd_app/update_check.dart';

void main() {
  group('stripTag', () {
    test('去掉 v 前缀', () {
      expect(stripTag('v0.1.1'), '0.1.1');
      expect(stripTag('0.1.1'), '0.1.1');
    });
  });

  group('compareVersions', () {
    test('按数字逐段比较，不是字典序', () {
      expect(compareVersions('0.2.0', '0.10.0'), lessThan(0),
          reason: '2 < 10，字典序会判反');
      expect(compareVersions('0.1.1', '0.1.0'), greaterThan(0));
      expect(compareVersions('0.1.0', '0.1.1'), lessThan(0));
    });

    test('段数不同按 0 补齐', () {
      expect(compareVersions('1.0', '1.0.0'), 0);
      expect(compareVersions('1.0.1', '1.0'), greaterThan(0));
    });

    test('与当前版本比较决定是否有更新', () {
      // 宿主机上的最新 release 是 v0.1.1，当前 App 是 0.1.1：不应提示更新
      expect(compareVersions(stripTag('v0.1.1'), appVersion), 0);
      // 假如最新是 v0.2.0：应提示更新
      expect(compareVersions(stripTag('v0.2.0'), appVersion), greaterThan(0));
    });
  });
}