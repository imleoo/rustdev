import 'dart:convert';
import 'dart:io';

import 'app_env.dart';
import 'i18n.dart';

/// 检查新版本的结果。
sealed class UpdateCheck {}

class UpdateCheckUpToDate extends UpdateCheck {}

class UpdateCheckAvailable extends UpdateCheck {
  UpdateCheckAvailable(this.tag, this.url);
  final String tag;
  final String url;
}

class UpdateCheckFailed extends UpdateCheck {
  UpdateCheckFailed(this.message);
  final String message;
}

const _latestReleaseUrl =
    'https://api.github.com/repos/imleoo/rustdev/releases/latest';

/// 从 `v0.1.1` 这样的 tag 取出 `0.1.1`；没有 `v` 前缀也接受。
String stripTag(String tag) => tag.startsWith('v') ? tag.substring(1) : tag;

/// 比较两个版本号：按点分段逐段比数字，段数不同按 0 补齐。
/// 返回正数表示 [a] 新，负数表示 [b] 新，0 表示相同。
int compareVersions(String a, String b) {
  final pa = a.split('.').map((s) => int.tryParse(s) ?? 0).toList();
  final pb = b.split('.').map((s) => int.tryParse(s) ?? 0).toList();
  final n = pa.length > pb.length ? pa.length : pb.length;
  for (var i = 0; i < n; i++) {
    final x = i < pa.length ? pa[i] : 0;
    final y = i < pb.length ? pb[i] : 0;
    if (x != y) return x - y;
  }
  return 0;
}

/// 读 GitHub Release 的最新 tag，与 [appVersion] 比较。
/// 请求会暴露 IP 给 GitHub（api.github.com），隐私文案里要写明。
Future<UpdateCheck> checkLatestRelease() async {
  final client = HttpClient()
    ..connectionTimeout = const Duration(seconds: 15);
  try {
    final req = await client.getUrl(Uri.parse(_latestReleaseUrl));
    req.headers.set('Accept', 'application/vnd.github+json');
    req.headers.set('User-Agent', 'rustdev-app/$appVersion');
    final resp = await req.close().timeout(const Duration(seconds: 15));
    final body = await resp.transform(utf8.decoder).join();
    if (resp.statusCode == 403) {
      return UpdateCheckFailed(tr('GitHub API 限流（未认证每小时 60 次），稍后再试', 'GitHub API rate limit (60 per hour unauthenticated); try again later'));
    }
    if (resp.statusCode != 200) {
      return UpdateCheckFailed(tr('GitHub 返回 ${resp.statusCode}', 'GitHub returned ${resp.statusCode}'));
    }
    final json = jsonDecode(body) as Map<String, dynamic>;
    final tag = json['tag_name'] as String? ?? '';
    final url = json['html_url'] as String? ??
        'https://github.com/imleoo/rustdev/releases';
    if (tag.isEmpty) return UpdateCheckFailed(tr('GitHub 返回里没有 tag_name', 'GitHub response has no tag_name'));
    final latest = stripTag(tag);
    if (compareVersions(latest, appVersion) > 0) {
      return UpdateCheckAvailable(tag, url);
    }
    return UpdateCheckUpToDate();
  } catch (e) {
    return UpdateCheckFailed('$e');
  } finally {
    client.close(force: true);
  }
}