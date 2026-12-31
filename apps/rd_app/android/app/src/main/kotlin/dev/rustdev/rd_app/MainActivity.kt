package dev.rustdev.rd_app

import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.ImageDecoder
import android.net.Uri
import android.os.Build
import android.provider.Settings
import androidx.core.content.FileProvider
import android.provider.MediaStore
import android.view.WindowManager
import io.flutter.embedding.android.FlutterActivity
import io.flutter.embedding.engine.FlutterEngine
import io.flutter.plugin.common.MethodChannel
import java.io.ByteArrayOutputStream
import java.io.File
import kotlin.concurrent.thread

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
                        "start" -> {
                            KeepAliveService.labels = call.arguments<Map<String, String>>() ?: emptyMap()
                            KeepAliveService.start(app)
                        }
                        "refresh" -> {
                            KeepAliveService.labels = call.arguments<Map<String, String>>() ?: emptyMap()
                            if (KeepAliveService.running) KeepAliveService.start(app)
                        }
                        "stop" -> KeepAliveService.stop(app)
                        else -> return@setMethodCallHandler result.notImplemented()
                    }
                    result.success(null)
                } catch (e: Exception) {
                    // 例如系统不允许此刻从后台启动前台服务
                    result.error("keep_alive", e.message, null)
                }
            }
        MethodChannel(flutterEngine.dartExecutor.binaryMessenger, "rustdev/screen")
            .setMethodCallHandler { call, result ->
                if (call.method != "keepOn") return@setMethodCallHandler result.notImplemented()
                if (call.arguments == true) {
                    window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
                } else {
                    window.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
                }
                result.success(null)
            }
        MethodChannel(flutterEngine.dartExecutor.binaryMessenger, "rustdev/update")
            .setMethodCallHandler { call, result ->
                val path = call.arguments as? String
                if (call.method != "install" || path == null) return@setMethodCallHandler result.notImplemented()
                try {
                    result.success(installApk(app, File(path)))
                } catch (e: Exception) {
                    result.error("update", e.message, null)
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
                    "pickImage" -> pickImage(result)
                    else -> result.notImplemented()
                }
            }
    }

    // 打开系统安装器；还没有“安装未知应用”权限时先带用户去开。签名是否与现装版本一致由系统检查
    private fun installApk(context: Context, apk: File): String? {
        if (Build.VERSION.SDK_INT >= 26 && !context.packageManager.canRequestPackageInstalls()) {
            startActivity(
                Intent(
                    Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES,
                    Uri.parse("package:${context.packageName}"),
                ),
            )
            return "need_permission"
        }
        val uri = FileProvider.getUriForFile(context, "${context.packageName}.update", apk)
        startActivity(
            Intent(Intent.ACTION_VIEW)
                .setDataAndType(uri, "application/vnd.android.package-archive")
                .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_ACTIVITY_NEW_TASK),
        )
        return null
    }

    private var pickResult: MethodChannel.Result? = null

    private fun pickImage(result: MethodChannel.Result) {
        if (pickResult != null) return result.success(null)
        val intent = if (Build.VERSION.SDK_INT >= 33) {
            Intent(MediaStore.ACTION_PICK_IMAGES)
        } else {
            Intent(Intent.ACTION_GET_CONTENT).addCategory(Intent.CATEGORY_OPENABLE).setType("image/*")
        }
        pickResult = result
        try {
            startActivityForResult(intent, PICK_IMAGE)
        } catch (e: Exception) {
            pickResult = null
            result.error("pick_image", e.message, null)
        }
    }

    @Deprecated("FlutterActivity 不是 ComponentActivity，只能用旧的回调")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        if (requestCode != PICK_IMAGE) return super.onActivityResult(requestCode, resultCode, data)
        val result = pickResult ?: return
        pickResult = null
        val uri = data?.data
        if (resultCode != RESULT_OK || uri == null) return result.success(null)
        val app = applicationContext
        // 大照片解码、压缩要几百毫秒，不能占主线程
        thread(name = "rd-pick-image") {
            try {
                val png = bitmapPng(decodeUpright(app, uri))
                runOnUiThread { result.success(png) }
            } catch (e: Throwable) {
                runOnUiThread { result.error("pick_image", e.message, null) }
            }
        }
    }

    // ImageDecoder 会按 EXIF 摆正照片；长边限制在 4096 以内，避免超大图片耗尽内存
    private fun decodeUpright(context: Context, uri: Uri): Bitmap {
        if (Build.VERSION.SDK_INT >= 28) {
            val source = ImageDecoder.createSource(context.contentResolver, uri)
            return ImageDecoder.decodeBitmap(source) { decoder, info, _ ->
                decoder.allocator = ImageDecoder.ALLOCATOR_SOFTWARE
                val longest = maxOf(info.size.width, info.size.height)
                if (longest > MAX_SIDE) decoder.setTargetSampleSize((longest + MAX_SIDE - 1) / MAX_SIDE)
            }
        }
        val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
        context.contentResolver.openInputStream(uri)?.use { BitmapFactory.decodeStream(it, null, bounds) }
        val options = BitmapFactory.Options()
        while (maxOf(bounds.outWidth, bounds.outHeight) / options.inSampleSize.coerceAtLeast(1) > MAX_SIDE) {
            options.inSampleSize = options.inSampleSize.coerceAtLeast(1) * 2
        }
        return context.contentResolver.openInputStream(uri)?.use { BitmapFactory.decodeStream(it, null, options) }
            ?: throw IllegalArgumentException("无法解码这张图片 / Cannot decode this image")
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
        const val MAX_SIDE = 4096
        const val PICK_IMAGE = 4101
    }
}
