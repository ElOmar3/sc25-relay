package com.elomar3.sc25host.service

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.net.wifi.WifiManager
import android.os.Build
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.os.PowerManager
import android.widget.Toast
import androidx.core.app.NotificationCompat
import androidx.core.content.ContextCompat
import com.elomar3.sc25host.MainActivity
import com.elomar3.sc25host.R
import com.elomar3.sc25host.data.HostSessionRepository
import com.elomar3.sc25host.model.HostErrorCode
import com.elomar3.sc25host.model.HostStatusParser
import com.elomar3.sc25host.model.HostUiState
import com.elomar3.sc25host.model.ScanReason
import com.elomar3.sc25host.nativebridge.Sc25HostNative
import com.elomar3.sc25host.nativebridge.StatusCallback
import com.elomar3.sc25host.ui.i18n.AppLanguage
import com.elomar3.sc25host.ui.i18n.AppStrings
import java.util.concurrent.ExecutorService
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicLong

class HostForegroundService : Service() {

    private val mainHandler = Handler(Looper.getMainLooper())
    private val nativeExecutor: ExecutorService = Executors.newSingleThreadExecutor { runnable ->
        Thread(runnable, "sc25-host-native-ctrl").apply { isDaemon = true }
    }
    private val sessionGeneration = AtomicLong(0)
    private val nativeSessionRunning = AtomicBoolean(false)

    private var wakeLock: PowerManager.WakeLock? = null
    private var wifiLock: WifiManager.WifiLock? = null
    private var isForegroundStarted: Boolean = false

    override fun onCreate() {
        super.onCreate()
        ensureNotificationChannel()
    }

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        when (intent?.action) {
            ACTION_STOP -> {
                stopHostAndService()
                return START_NOT_STICKY
            }

            ACTION_COPY_ADDRESS -> {
                copyActiveAddressToClipboard()
                return START_STICKY
            }

            ACTION_REFRESH_NOTIFICATION -> {
                if (isForegroundStarted) {
                    updateNotification(HostSessionRepository.state.value)
                }
                return START_STICKY
            }

            ACTION_START, null -> {
                val initialPublic = intent?.getBooleanExtra(EXTRA_INITIAL_PUBLIC, false) ?: false
                val initialPassword = intent?.getStringExtra(EXTRA_INITIAL_PASSWORD)
                val localPort = intent?.getIntExtra(EXTRA_LOCAL_PORT, 0) ?: 0
                startHostSession(initialPublic, initialPassword, localPort)
                return START_STICKY
            }

            else -> return START_STICKY
        }
    }

    private fun startHostSession(
        initialPublic: Boolean,
        initialPassword: String?,
        localPort: Int,
    ) {
        if (localPort != 0 && localPort !in 1..65535) {
            HostSessionRepository.updateActiveLocalPort(0)
            val errorState = HostUiState.Error(HostErrorCode.UNKNOWN)
            HostSessionRepository.updateState(errorState)
            promoteToForeground(errorState)
            return
        }

        val initialState = HostUiState.Scanning(ScanReason.INITIAL)
        HostSessionRepository.updateActiveLocalPort(localPort)
        HostSessionRepository.updateState(initialState)
        promoteToForeground(initialState)
        acquireLocks()

        val generation = sessionGeneration.incrementAndGet()
        nativeExecutor.execute {
            if (sessionGeneration.get() != generation) return@execute

            if (!Sc25HostNative.ensureLoaded()) {
                val errorState = HostUiState.Error(HostErrorCode.UNKNOWN)
                HostSessionRepository.updateState(errorState)
                mainHandler.post { updateNotification(errorState) }
                return@execute
            }

            val callback = object : StatusCallback {
                override fun onStatusJson(json: String) {
                    if (sessionGeneration.get() != generation) return
                    val parsed = HostStatusParser.parse(json)
                    HostSessionRepository.updateState(parsed)
                    mainHandler.post {
                        if (sessionGeneration.get() == generation) {
                            updateNotification(parsed)
                        }
                    }
                }
            }

            val started = Sc25HostNative.nativeStart(
                callback,
                initialPublic,
                initialPassword,
                localPort,
            )
            if (!started) {
                nativeSessionRunning.set(false)
                if (sessionGeneration.get() == generation) {
                    val errorState = HostUiState.Error(HostErrorCode.UNKNOWN)
                    HostSessionRepository.updateState(errorState)
                    mainHandler.post { updateNotification(errorState) }
                }
            } else if (sessionGeneration.get() != generation) {
                nativeSessionRunning.set(false)
                Sc25HostNative.nativeStop()
            } else {
                nativeSessionRunning.set(true)
            }
        }
    }

    private fun stopHostAndService() {
        sessionGeneration.incrementAndGet()
        val needsNativeStop = nativeSessionRunning.getAndSet(false)
        nativeExecutor.execute {
            try {
                if (needsNativeStop && Sc25HostNative.ensureLoaded()) {
                    Sc25HostNative.nativeStop()
                }
            } finally {
                HostSessionRepository.updateActiveLocalPort(0)
                HostSessionRepository.updateState(HostUiState.Idle)
                mainHandler.post {
                    try {
                        releaseLocks()
                        isForegroundStarted = false
                        stopForeground(STOP_FOREGROUND_REMOVE)
                    } finally {
                        stopSelf()
                    }
                }
            }
        }
    }

    private fun copyActiveAddressToClipboard() {
        val address = HostSessionRepository.currentActiveAddress() ?: return
        val clipboard = getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager ?: return
        clipboard.setPrimaryClip(ClipData.newPlainText("SC25 Host", address))

        val strings = currentStrings()
        mainHandler.post {
            Toast.makeText(applicationContext, strings.toastAddressCopied, Toast.LENGTH_SHORT)
                .show()
        }
    }

    private fun promoteToForeground(state: HostUiState) {
        ensureNotificationChannel()
        val notification = buildNotification(state)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
            startForeground(
                NOTIFICATION_ID,
                notification,
                ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE,
            )
        } else {
            startForeground(NOTIFICATION_ID, notification)
        }
        isForegroundStarted = true
    }

    private fun updateNotification(state: HostUiState) {
        if (!isForegroundStarted) return
        val manager = getSystemService(Context.NOTIFICATION_SERVICE) as? NotificationManager ?: return
        manager.notify(NOTIFICATION_ID, buildNotification(state))
    }

    private fun ensureNotificationChannel() {
        val manager = getSystemService(Context.NOTIFICATION_SERVICE) as? NotificationManager ?: return
        val strings = currentStrings()
        val channel = NotificationChannel(
            CHANNEL_ID,
            strings.notificationChannelName,
            NotificationManager.IMPORTANCE_LOW,
        ).apply {
            description = strings.notificationChannelDesc
            setShowBadge(false)
        }
        manager.createNotificationChannel(channel)
    }

    private fun buildNotification(state: HostUiState): Notification {
        val strings = currentStrings()
        val contentText = when (state) {
            is HostUiState.Scanning -> when (state.reason) {
                ScanReason.INITIAL -> strings.notificationScanning
                ScanReason.WORLD_CLOSED -> strings.notificationWorldClosed
            }

            is HostUiState.Connecting -> strings.notificationConnecting
            is HostUiState.Active -> {
                if (state.maxPlayers > 0) {
                    "${strings.notificationOnlinePrefix} · ${state.publicAddress} · ${state.players}/${state.maxPlayers}"
                } else {
                    "${strings.notificationOnlinePrefix} · ${state.publicAddress}"
                }
            }

            is HostUiState.Error -> strings.notificationError
            HostUiState.Idle -> strings.statusIdle
        }

        val openAppIntent = Intent(this, MainActivity::class.java).apply {
            flags = Intent.FLAG_ACTIVITY_SINGLE_TOP or Intent.FLAG_ACTIVITY_CLEAR_TOP
        }
        val openAppPendingIntent = PendingIntent.getActivity(
            this,
            REQUEST_OPEN_APP,
            openAppIntent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )

        val builder = NotificationCompat.Builder(this, CHANNEL_ID)
            .setSmallIcon(R.drawable.ic_notification)
            .setContentTitle(strings.appTitle)
            .setContentText(contentText)
            .setStyle(NotificationCompat.BigTextStyle().bigText(contentText))
            .setContentIntent(openAppPendingIntent)
            .setOngoing(true)
            .setOnlyAlertOnce(true)
            .setSilent(true)
            .setPriority(NotificationCompat.PRIORITY_LOW)
            .setCategory(NotificationCompat.CATEGORY_SERVICE)
            .setColor(0xFFE08E45.toInt())

        if (state is HostUiState.Active && state.publicAddress.isNotBlank()) {
            val copyIntent = Intent(this, HostForegroundService::class.java).apply {
                action = ACTION_COPY_ADDRESS
            }
            val copyPendingIntent = PendingIntent.getService(
                this,
                REQUEST_COPY_ADDRESS,
                copyIntent,
                PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
            )
            builder.addAction(0, strings.notificationCopyAction, copyPendingIntent)
        }

        val stopIntent = Intent(this, HostForegroundService::class.java).apply {
            action = ACTION_STOP
        }
        val stopPendingIntent = PendingIntent.getService(
            this,
            REQUEST_STOP,
            stopIntent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )
        builder.addAction(0, strings.notificationStopAction, stopPendingIntent)

        return builder.build()
    }

    private fun acquireLocks() {
        try {
            if (wakeLock == null) {
                val pm = getSystemService(Context.POWER_SERVICE) as? PowerManager
                wakeLock = pm?.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, WAKE_LOCK_TAG)?.apply {
                    setReferenceCounted(false)
                }
            }
            if (wakeLock?.isHeld == false) {
                wakeLock?.acquire()
            }
        } catch (_: SecurityException) {
            // Keep running even if the system restricts wake lock acquisition.
        }

        try {
            if (wifiLock == null) {
                val wm = applicationContext.getSystemService(Context.WIFI_SERVICE) as? WifiManager
                val mode = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                    WifiManager.WIFI_MODE_FULL_LOW_LATENCY
                } else {
                    @Suppress("DEPRECATION")
                    WifiManager.WIFI_MODE_FULL_HIGH_PERF
                }
                wifiLock = wm?.createWifiLock(mode, WIFI_LOCK_TAG)?.apply {
                    setReferenceCounted(false)
                }
            }
            if (wifiLock?.isHeld == false) {
                wifiLock?.acquire()
            }
        } catch (_: SecurityException) {
            // Keep running even if the system restricts Wi-Fi lock acquisition.
        }
    }

    private fun releaseLocks() {
        try {
            if (wifiLock?.isHeld == true) {
                wifiLock?.release()
            }
        } catch (_: RuntimeException) {
            // Ignore already-released locks.
        } finally {
            wifiLock = null
        }

        try {
            if (wakeLock?.isHeld == true) {
                wakeLock?.release()
            }
        } catch (_: RuntimeException) {
            // Ignore already-released locks.
        } finally {
            wakeLock = null
        }
    }

    private fun currentStrings(): AppStrings =
        AppStrings.forLanguage(AppLanguage.load(applicationContext))

    override fun onDestroy() {
        sessionGeneration.incrementAndGet()
        val needsNativeStop = nativeSessionRunning.getAndSet(false)
        HostSessionRepository.updateActiveLocalPort(0)
        HostSessionRepository.updateState(HostUiState.Idle)
        releaseLocks()
        if (needsNativeStop && Sc25HostNative.ensureLoaded()) {
            nativeExecutor.execute {
                try {
                    Sc25HostNative.nativeStop()
                } finally {
                    nativeExecutor.shutdown()
                }
            }
        } else {
            nativeExecutor.shutdown()
        }
        super.onDestroy()
    }

    companion object {
        private const val CHANNEL_ID = "sc25_host_status"
        private const val NOTIFICATION_ID = 2501
        private const val REQUEST_OPEN_APP = 100
        private const val REQUEST_COPY_ADDRESS = 101
        private const val REQUEST_STOP = 102
        private const val WAKE_LOCK_TAG = "sc25host:HostWakeLock"
        private const val WIFI_LOCK_TAG = "sc25host:HostWifiLock"

        const val ACTION_START = "com.elomar3.sc25host.action.START"
        const val ACTION_STOP = "com.elomar3.sc25host.action.STOP"
        const val ACTION_COPY_ADDRESS = "com.elomar3.sc25host.action.COPY_ADDRESS"
        const val ACTION_REFRESH_NOTIFICATION = "com.elomar3.sc25host.action.REFRESH_NOTIFICATION"

        const val EXTRA_INITIAL_PUBLIC = "extra_initial_public"
        const val EXTRA_INITIAL_PASSWORD = "extra_initial_password"
        const val EXTRA_LOCAL_PORT = "extra_local_port"

        fun start(
            context: Context,
            initialPublic: Boolean = false,
            initialPassword: String? = null,
            localPort: Int = 0,
        ) {
            val intent = Intent(context, HostForegroundService::class.java).apply {
                action = ACTION_START
                putExtra(EXTRA_INITIAL_PUBLIC, initialPublic)
                if (initialPassword != null) {
                    putExtra(EXTRA_INITIAL_PASSWORD, initialPassword)
                }
                putExtra(EXTRA_LOCAL_PORT, localPort)
            }
            ContextCompat.startForegroundService(context, intent)
        }

        fun stop(context: Context) {
            val intent = Intent(context, HostForegroundService::class.java).apply {
                action = ACTION_STOP
            }
            try {
                context.startService(intent)
            } catch (_: IllegalStateException) {
                HostSessionRepository.updateState(HostUiState.Idle)
            }
        }

        fun refreshNotification(context: Context) {
            if (HostSessionRepository.state.value is HostUiState.Idle) return
            val intent = Intent(context, HostForegroundService::class.java).apply {
                action = ACTION_REFRESH_NOTIFICATION
            }
            try {
                context.startService(intent)
            } catch (_: IllegalStateException) {
                // Ignore if service is not running.
            }
        }
    }
}
