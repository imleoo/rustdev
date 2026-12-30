// 手机端统一主题：深蓝黑底、带描边的圆角卡片、紫色强调色。页面只从这里取颜色。
import 'package:flutter/material.dart';

abstract final class AppColors {
  static const background = Color(0xFF0B0C13);
  static const card = Color(0xFF131622);
  static const cardHeader = Color(0xFF191D2C);
  static const border = Color(0xFF272C40);
  static const chip = Color(0xFF1F2334);
  static const muted = Color(0xFF9AA0B5);
  static const primary = Color(0xFF5752DE);
  static const accent = Color(0xFFA9A4FF);
  static const info = Color(0xFF6B9BFF);
  static const success = Color(0xFF41CC70);
  static const warning = Colors.orangeAccent;
  static const danger = Colors.redAccent;

  /// 用量条的填充渐变
  static const meter = [Color(0xFF5B5BE6), Color(0xFFA97BF5)];
}

ThemeData appTheme() {
  final scheme =
      ColorScheme.fromSeed(
        seedColor: Colors.indigo,
        brightness: Brightness.dark,
      ).copyWith(
        primary: AppColors.accent,
        onPrimary: const Color(0xFF17153F),
        surface: AppColors.background,
        onSurfaceVariant: AppColors.muted,
        surfaceContainerLow: AppColors.card,
        surfaceContainer: AppColors.card,
        surfaceContainerHigh: AppColors.cardHeader,
        surfaceContainerHighest: AppColors.chip,
        outlineVariant: AppColors.border,
      );
  final cardShape = RoundedRectangleBorder(
    borderRadius: BorderRadius.circular(16),
    side: const BorderSide(color: AppColors.border),
  );
  return ThemeData(
    useMaterial3: true,
    colorScheme: scheme,
    scaffoldBackgroundColor: AppColors.background,
    appBarTheme: const AppBarTheme(
      backgroundColor: AppColors.background,
      surfaceTintColor: Colors.transparent,
      scrolledUnderElevation: 0,
      shape: Border(bottom: BorderSide(color: AppColors.border)),
    ),
    cardTheme: CardThemeData(
      color: AppColors.card,
      elevation: 0,
      margin: const EdgeInsets.symmetric(vertical: 6),
      clipBehavior: Clip.antiAlias,
      shape: cardShape,
    ),
    dividerTheme: const DividerThemeData(color: AppColors.border),
    floatingActionButtonTheme: FloatingActionButtonThemeData(
      backgroundColor: AppColors.primary,
      foregroundColor: Colors.white,
      shape: RoundedRectangleBorder(borderRadius: BorderRadius.circular(16)),
    ),
    filledButtonTheme: FilledButtonThemeData(
      style: FilledButton.styleFrom(
        backgroundColor: AppColors.primary,
        foregroundColor: Colors.white,
      ),
    ),
    bottomSheetTheme: const BottomSheetThemeData(
      backgroundColor: AppColors.card,
    ),
    dialogTheme: DialogThemeData(
      backgroundColor: AppColors.card,
      shape: cardShape,
    ),
  );
}

/// 圆角色块图标：工具、宿主机、项目的行首。
class IconTile extends StatelessWidget {
  const IconTile(this.icon, this.color, {super.key, this.size = 36});
  final IconData icon;
  final Color color;
  final double size;

  @override
  Widget build(BuildContext context) => Container(
    width: size,
    height: size,
    decoration: BoxDecoration(
      color: color.withValues(alpha: 0.18),
      borderRadius: BorderRadius.circular(size * 0.28),
    ),
    child: Icon(icon, size: size * 0.6, color: color),
  );
}
