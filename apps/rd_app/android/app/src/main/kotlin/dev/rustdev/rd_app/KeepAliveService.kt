package dev.rustdev.rd_app

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.Build
import android.os.IBinder

/**
 * 连着宿主机时运行的前台服务：让进程在切后台、锁屏、从最近任务划掉之后继续活着，
 * 连接里的“会话在等你”才收得到。连接本身仍由 Dart/Rust 持有，这里只负责保活。
 */
class KeepAliveService : Service() {
    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        if (intent?.action == ACTION_STOP) {
            running = false
            stopSelf()
            return START_NOT_STICKY
        }
        running = true
        val notification = notification()
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            startForeground(ID, notification, ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE)
        } else {
            startForeground(ID, notification)
        }
        // 进程被系统杀掉后连接已经没了，单独拉起服务没有意义
        return START_NOT_STICKY
    }

    override fun onDestroy() {
        running = false
        super.onDestroy()
    }

    @Suppress("DEPRECATION")
    private fun notification(): Notification {
        val builder = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            getSystemService(NotificationManager::class.java).createNotificationChannel(
                NotificationChannel(CHANNEL, labels["channel"] ?: "保持连接", NotificationManager.IMPORTANCE_LOW),
            )
            Notification.Builder(this, CHANNEL)
        } else {
            Notification.Builder(this)
        }
        val open = PendingIntent.getActivity(
            this,
            0,
            Intent(this, MainActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP),
            PendingIntent.FLAG_IMMUTABLE,
        )
        val stop = PendingIntent.getService(
            this,
            1,
            Intent(this, KeepAliveService::class.java).setAction(ACTION_STOP),
            PendingIntent.FLAG_IMMUTABLE,
        )
        return builder
            .setSmallIcon(R.drawable.ic_stat_rd)
            .setContentTitle(labels["title"] ?: "正在保持与电脑的连接")
            .setContentText(labels["text"] ?: "会话等你时会提醒")
            .setContentIntent(open)
            .addAction(Notification.Action.Builder(null as android.graphics.drawable.Icon?, labels["stop"] ?: "停止后台连接", stop).build())
            .setOngoing(true)
            .build()
    }

    companion object {
        private const val CHANNEL = "keep_alive"
        private const val ID = 100

        /** 通知文案，由 Flutter 按界面语言给出。 */
        var labels: Map<String, String> = emptyMap()
        private const val ACTION_STOP = "dev.rustdev.rd_app.STOP_KEEP_ALIVE"

        /** 服务在运行（或刚请求启动）：此时界面销毁不带走 Flutter 引擎。 */
        @Volatile
        var running = false
            private set

        fun start(context: Context) {
            val intent = Intent(context, KeepAliveService::class.java)
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                context.startForegroundService(intent)
            } else {
                context.startService(intent)
            }
            running = true
        }

        fun stop(context: Context) {
            running = false
            context.stopService(Intent(context, KeepAliveService::class.java))
        }
    }
}
