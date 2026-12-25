package dev.rustdev.rd_app

import android.content.ClipboardManager
import android.content.Context
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import io.flutter.embedding.android.FlutterActivity
import io.flutter.embedding.engine.FlutterEngine
import io.flutter.plugin.common.MethodChannel
import java.io.ByteArrayOutputStream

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
        MethodChannel(flutterEngine.dartExecutor.binaryMessenger, "rustdev/image_paste")
            .setMethodCallHandler { call, result ->
                when (call.method) {
                    "getClipboardImage" -> try {
                        result.success(clipboardImage(app))
                    } catch (e: Exception) {
                        result.error("clipboard_image", e.message, null)
                    }
                    else -> result.notImplemented()
                }
            }
    }

    // 读取剪贴板里的第一张图片，统一转成不超过 3 MB 的 PNG；没有图片返回 null。
    private fun clipboardImage(context: Context): ByteArray? {
        val manager = context.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager ?: return null
        val clip = manager.primaryClip ?: return null
        for (i in 0 until clip.itemCount) {
            val uri = clip.getItemAt(i).uri ?: continue
            val mime = context.contentResolver.getType(uri)
            if (mime == null || !mime.startsWith("image/")) continue
            val bitmap = try {
                context.contentResolver.openInputStream(uri)?.use { BitmapFactory.decodeStream(it) }
            } catch (_: Exception) {
                null
            } ?: continue
            return bitmapPng(bitmap)
        }
        return null
    }

    private fun bitmapPng(source: Bitmap): ByteArray {
        var bmp = source
        while (true) {
            val out = ByteArrayOutputStream()
            bmp.compress(Bitmap.CompressFormat.PNG, 100, out)
            if (out.size() <= MAX_PASTED_IMAGE || (bmp.width <= 320 && bmp.height <= 320)) return out.toByteArray()
            val w = maxOf(1, (bmp.width * 0.75f).toInt())
            val h = maxOf(1, (bmp.height * 0.75f).toInt())
            val next = Bitmap.createScaledBitmap(bmp, w, h, true)
            if (next !== bmp) bmp.recycle()
            bmp = next
        }
    }

    override fun onDestroy() {
        val destroying = shouldDestroyEngineWithHost()
        super.onDestroy()
        if (destroying) cached = null
    }

    private companion object {
        var cached: FlutterEngine? = null
        const val MAX_PASTED_IMAGE = 3 * 1024 * 1024
    }
}
