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
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.core.content.ContextCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import com.elomar3.sc25host.data.HostSessionRepository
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
                var language by remember { mutableStateOf(AppLanguage.load(applicationContext)) }
                var needsBatteryExemption by remember {
                    mutableStateOf(!isIgnoringBatteryOptimizations())
                }

                val lifecycleOwner = LocalLifecycleOwner.current
                DisposableEffect(lifecycleOwner) {
                    val observer = LifecycleEventObserver { _, event ->
                        if (event == Lifecycle.Event.ON_RESUME) {
                            needsBatteryExemption = !isIgnoringBatteryOptimizations()
                        }
                    }
                    lifecycleOwner.lifecycle.addObserver(observer)
                    onDispose { lifecycleOwner.lifecycle.removeObserver(observer) }
                }

                val notificationPermissionLauncher = rememberLauncherForActivityResult(
                    contract = ActivityResultContracts.RequestPermission(),
                ) {
                    HostForegroundService.start(applicationContext)
                }

                HostScreen(
                    uiState = uiState,
                    language = language,
                    showBatteryWarning = needsBatteryExemption,
                    onLanguageChange = { next ->
                        language = next
                        AppLanguage.save(applicationContext, next)
                        HostForegroundService.refreshNotification(applicationContext)
                    },
                    onRequestBatteryExemption = { requestIgnoreBatteryOptimizations() },
                    onStartHost = {
                        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
                            ContextCompat.checkSelfPermission(
                                this,
                                Manifest.permission.POST_NOTIFICATIONS,
                            ) != PackageManager.PERMISSION_GRANTED
                        ) {
                            notificationPermissionLauncher.launch(
                                Manifest.permission.POST_NOTIFICATIONS,
                            )
                        } else {
                            HostForegroundService.start(applicationContext)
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
