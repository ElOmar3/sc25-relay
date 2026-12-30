package com.elomar3.sc25host

import android.Manifest
import android.annotation.SuppressLint
import android.content.ActivityNotFoundException
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.PowerManager
import android.provider.Settings
import androidx.activity.ComponentActivity
import androidx.activity.SystemBarStyle
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.core.content.ContextCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import com.elomar3.sc25host.data.HostSessionRepository
import com.elomar3.sc25host.model.HostUiState
import com.elomar3.sc25host.model.LocalPortValidator
import com.elomar3.sc25host.service.HostForegroundService
import com.elomar3.sc25host.ui.HostScreen
import com.elomar3.sc25host.ui.i18n.AppLanguage
import com.elomar3.sc25host.ui.theme.CarbonTheme

class MainActivity : ComponentActivity() {

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge(
            statusBarStyle = SystemBarStyle.dark(0xFF08090B.toInt()),
            navigationBarStyle = SystemBarStyle.dark(0xFF08090B.toInt()),
        )

        setContent {
            CarbonTheme {
                val uiState by HostSessionRepository.state.collectAsStateWithLifecycle()
                val activeLocalPort by HostSessionRepository.activeLocalPort.collectAsStateWithLifecycle()
                var language by remember { mutableStateOf(AppLanguage.load(applicationContext)) }
                var localPortInput by rememberSaveable { mutableStateOf("") }
                var pendingStartLocalPort by rememberSaveable { mutableIntStateOf(0) }
                var needsBatteryExemption by remember {
                    mutableStateOf(!isIgnoringBatteryOptimizations())
                }
                var notificationsGranted by remember {
                    mutableStateOf(isNotificationsGranted())
                }
                var notificationPermissionDenied by remember {
                    mutableStateOf(false)
                }

                val lifecycleOwner = LocalLifecycleOwner.current
                DisposableEffect(lifecycleOwner) {
                    val observer = LifecycleEventObserver { _, event ->
                        if (event == Lifecycle.Event.ON_RESUME) {
                            needsBatteryExemption = !isIgnoringBatteryOptimizations()
                            val granted = isNotificationsGranted()
                            notificationsGranted = granted
                            if (granted) {
                                notificationPermissionDenied = false
                            }
                        }
                    }
                    lifecycleOwner.lifecycle.addObserver(observer)
                    onDispose { lifecycleOwner.lifecycle.removeObserver(observer) }
                }

                val notificationPermissionLauncher = rememberLauncherForActivityResult(
                    contract = ActivityResultContracts.RequestPermission(),
                ) { granted ->
                    notificationsGranted = granted
                    notificationPermissionDenied = !granted
                    HostForegroundService.start(
                        applicationContext,
                        localPort = pendingStartLocalPort,
                    )
                }

                val showNotificationWarning =
                    Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
                        !notificationsGranted &&
                        (notificationPermissionDenied || uiState !is HostUiState.Idle)

                HostScreen(
                    uiState = uiState,
                    language = language,
                    localPortInput = localPortInput,
                    activeLocalPort = activeLocalPort,
                    showBatteryWarning = needsBatteryExemption,
                    showNotificationWarning = showNotificationWarning,
                    onLanguageChange = { next ->
                        language = next
                        AppLanguage.save(applicationContext, next)
                        HostForegroundService.refreshNotification(applicationContext)
                    },
                    onLocalPortInputChange = { next ->
                        if (next.length <= LocalPortValidator.MAX_INPUT_LENGTH &&
                            next.all { it.isDigit() }
                        ) {
                            localPortInput = next
                        }
                    },
                    onRequestBatteryExemption = { requestIgnoreBatteryOptimizations() },
                    onOpenNotificationSettings = { openNotificationSettings() },
                    onStartHost = {
                        val validatedPort =
                            LocalPortValidator.toNativePortOrNull(localPortInput) ?: return@HostScreen
                        pendingStartLocalPort = validatedPort
                        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
                            !isNotificationsGranted()
                        ) {
                            notificationPermissionLauncher.launch(
                                Manifest.permission.POST_NOTIFICATIONS,
                            )
                        } else {
                            HostForegroundService.start(
                                applicationContext,
                                localPort = validatedPort,
                            )
                        }
                    },
                    onStopHost = {
                        HostForegroundService.stop(applicationContext)
                    },
                    onCopyAddress = { address ->
                        copyAddress(address)
                    },
                    onTogglePublic = { isPublic ->
                        HostSessionRepository.setPublic(isPublic)
                    },
                    onApplyPublicPassword = { password ->
                        HostSessionRepository.setPublicPassword(password)
                    },
                    onOpenWebDirectory = {
                        openExternalUrl(WEB_DIRECTORY_URL)
                    },
                )
            }
        }
    }

    private fun isNotificationsGranted(): Boolean {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) return true
        return ContextCompat.checkSelfPermission(
            this,
            Manifest.permission.POST_NOTIFICATIONS,
        ) == PackageManager.PERMISSION_GRANTED
    }

    private fun openNotificationSettings() {
        val notificationSettingsIntent = Intent(Settings.ACTION_APP_NOTIFICATION_SETTINGS).apply {
            putExtra(Settings.EXTRA_APP_PACKAGE, packageName)
        }
        try {
            startActivity(notificationSettingsIntent)
        } catch (_: ActivityNotFoundException) {
            try {
                val appDetailsIntent = Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS).apply {
                    data = Uri.parse("package:$packageName")
                }
                startActivity(appDetailsIntent)
            } catch (_: ActivityNotFoundException) {
                // Device does not expose app settings.
            }
        }
    }

    private fun isIgnoringBatteryOptimizations(): Boolean {
        val powerManager = getSystemService(Context.POWER_SERVICE) as? PowerManager ?: return true
        return powerManager.isIgnoringBatteryOptimizations(packageName)
    }

    @SuppressLint("BatteryLife")
    private fun requestIgnoreBatteryOptimizations() {
        val directIntent = Intent(Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS).apply {
            data = Uri.parse("package:$packageName")
        }
        try {
            startActivity(directIntent)
        } catch (_: ActivityNotFoundException) {
            try {
                startActivity(Intent(Settings.ACTION_IGNORE_BATTERY_OPTIMIZATION_SETTINGS))
            } catch (_: ActivityNotFoundException) {
                // Device does not expose battery optimization settings.
            }
        }
    }

    private fun copyAddress(address: String) {
        val clipboard = getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager ?: return
        clipboard.setPrimaryClip(ClipData.newPlainText("SC25 Host", address))
    }

    private fun openExternalUrl(url: String) {
        try {
            startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(url)))
        } catch (_: ActivityNotFoundException) {
            // No browser available.
        }
    }

    companion object {
        private const val WEB_DIRECTORY_URL = "https://sc25-web.pages.dev/"
    }
}
