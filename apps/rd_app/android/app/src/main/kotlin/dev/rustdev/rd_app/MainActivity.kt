package dev.rustdev.rd_app

import android.content.Context
import io.flutter.embedding.android.FlutterActivity
import io.flutter.embedding.engine.FlutterEngine
import io.flutter.plugin.common.MethodChannel

class MainActivity : FlutterActivity() {
    // 引擎按进程缓存：前台服务运行期间，划掉界面后 Dart 侧的连接仍在，重新打开回到原来的页面
    override fun provideFlutterEngine(context: Context): FlutterEngine =
        cached ?: FlutterEngine(context.applicationContext).also { cached = it }

    override fun shouldDestroyEngineWithHost(): Boolean = !KeepAliveService.running

    override fun configureFlutterEngine(flutterEngine: FlutterEngine) {
        super.configureFlutterEngine(flutterEngine)
        val app = applicationContext
        MethodChannel(flutterEngine.dartExecutor.binaryMessenger, "rustdev/keep_alive")
            .setMethodCallHandler { call, result ->
                try {
                    when (call.method) {
                        "start" -> KeepAliveService.start(app)
                        "stop" -> KeepAliveService.stop(app)
                        else -> return@setMethodCallHandler result.notImplemented()
                    }
                    result.success(null)
                } catch (e: Exception) {
                    // 例如系统不允许此刻从后台启动前台服务
                    result.error("keep_alive", e.message, null)
                }
            }
    }

    override fun onDestroy() {
        val destroying = shouldDestroyEngineWithHost()
        super.onDestroy()
        if (destroying) cached = null
    }

    private companion object {
        var cached: FlutterEngine? = null
    }
}
