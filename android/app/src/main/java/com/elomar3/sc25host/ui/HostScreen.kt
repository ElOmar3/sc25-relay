package com.elomar3.sc25host.ui

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.systemBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.OutlinedTextFieldDefaults
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.SwitchDefaults
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.elomar3.sc25host.model.HostUiState
import com.elomar3.sc25host.model.LocalPortValidation
import com.elomar3.sc25host.model.LocalPortValidator
import com.elomar3.sc25host.model.ScanReason
import com.elomar3.sc25host.ui.i18n.AppLanguage
import com.elomar3.sc25host.ui.i18n.AppStrings
import com.elomar3.sc25host.ui.theme.CarbonPalette
import kotlinx.coroutines.delay
import kotlin.math.PI
import kotlin.math.cos
import kotlin.math.sin

private const val MAX_PASSWORD_INPUT_CHARS = 48

@Composable
fun HostScreen(
    uiState: HostUiState,
    language: AppLanguage,
    localPortInput: String,
    activeLocalPort: Int,
    showBatteryWarning: Boolean,
    showNotificationWarning: Boolean,
    onLanguageChange: (AppLanguage) -> Unit,
    onLocalPortInputChange: (String) -> Unit,
    onRequestBatteryExemption: () -> Unit,
    onOpenNotificationSettings: () -> Unit,
    onStartHost: () -> Unit,
    onStopHost: () -> Unit,
    onCopyAddress: (String) -> Unit,
    onTogglePublic: (Boolean) -> Unit,
    onApplyPublicPassword: (String?) -> Unit,
    onOpenWebDirectory: () -> Unit,
) {
    val strings = AppStrings.forLanguage(language)
    val scrollState = rememberScrollState()
    val localPortValidation = LocalPortValidator.validate(localPortInput)
    val isLocalPortValid = localPortValidation !is LocalPortValidation.Invalid

    var advancedExpanded by remember { mutableStateOf(false) }
    var copiedNonce by remember { mutableIntStateOf(0) }
    var copiedActive by remember { mutableStateOf(false) }

    LaunchedEffect(copiedNonce) {
        if (copiedNonce > 0) {
            copiedActive = true
            delay(2000L)
            copiedActive = false
        }
    }

    LaunchedEffect(uiState is HostUiState.Active) {
        if (uiState !is HostUiState.Active) {
            copiedActive = false
        }
    }

    Surface(
        modifier = Modifier.fillMaxSize(),
        color = CarbonPalette.Background,
    ) {
        Column(
            modifier = Modifier
                .fillMaxSize()
                .systemBarsPadding()
                .imePadding()
                .verticalScroll(scrollState)
                .padding(horizontal = 18.dp, vertical = 16.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            HeaderSection(
                uiState = uiState,
                language = language,
                strings = strings,
                onLanguageChange = onLanguageChange,
            )

            if (showBatteryWarning) {
                BatteryOptimizationCard(
                    strings = strings,
                    onRequestBatteryExemption = onRequestBatteryExemption,
                )
            }

            if (showNotificationWarning) {
                NotificationPermissionCard(
                    strings = strings,
                    onOpenNotificationSettings = onOpenNotificationSettings,
                )
            }

            when (uiState) {
                HostUiState.Idle -> {
                    IdleSection(
                        strings = strings,
                        startEnabled = isLocalPortValid,
                        onStartHost = onStartHost,
                    )
                }

                is HostUiState.Scanning -> {
                    ScanningSection(
                        reason = uiState.reason,
                        activeLocalPort = activeLocalPort,
                        strings = strings,
                        onStopHost = onStopHost,
                    )
                }

                is HostUiState.Connecting -> {
                    ConnectingSection(
                        strings = strings,
                        onStopHost = onStopHost,
                    )
                }

                is HostUiState.Active -> {
                    ActiveSection(
                        info = uiState,
                        strings = strings,
                        copiedActive = copiedActive,
                        onCopyAddress = {
                            onCopyAddress(uiState.publicAddress)
                            copiedNonce += 1
                        },
                        onTogglePublic = onTogglePublic,
                        onApplyPublicPassword = onApplyPublicPassword,
                        onStopHost = onStopHost,
                    )
                }

                is HostUiState.Error -> {
                    ErrorSection(
                        state = uiState,
                        retryEnabled = isLocalPortValid,
                        strings = strings,
                        onRetry = onStartHost,
                        onStop = onStopHost,
                    )
                }
            }

            AdvancedSettingsCard(
                expanded = advancedExpanded,
                onToggleExpanded = { advancedExpanded = !advancedExpanded },
                editable = uiState is HostUiState.Idle,
                localPortInput = localPortInput,
                activeLocalPort = activeLocalPort,
                validation = localPortValidation,
                strings = strings,
                onLocalPortInputChange = onLocalPortInputChange,
            )

            Spacer(modifier = Modifier.height(4.dp))

            Box(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(bottom = 8.dp),
                contentAlignment = Alignment.Center,
            ) {
                Text(
                    text = strings.webLinkLabel,
                    color = CarbonPalette.Copper,
                    fontSize = 13.sp,
                    textDecoration = TextDecoration.Underline,
                    modifier = Modifier
                        .clip(RoundedCornerShape(6.dp))
                        .clickable(onClick = onOpenWebDirectory)
                        .padding(horizontal = 8.dp, vertical = 4.dp),
                )
            }
        }
    }
}

@Composable
private fun HeaderSection(
    uiState: HostUiState,
    language: AppLanguage,
    strings: AppStrings,
    onLanguageChange: (AppLanguage) -> Unit,
) {
    val (dotColor, statusText, shouldPulse) = when (uiState) {
        HostUiState.Idle -> Triple(CarbonPalette.TextSecondary, strings.statusIdle, false)
        is HostUiState.Scanning -> Triple(CarbonPalette.StatusAmber, strings.statusScanning, true)
        is HostUiState.Connecting -> Triple(CarbonPalette.StatusAmber, strings.statusConnecting, true)
        is HostUiState.Active -> Triple(CarbonPalette.StatusGreen, strings.statusActive, false)
        is HostUiState.Error -> Triple(CarbonPalette.StatusRed, strings.statusError, false)
    }

    Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.SpaceBetween,
        ) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                BrandMark()
                Text(
                    text = strings.appTitle,
                    color = CarbonPalette.TextPrimary,
                    fontSize = 20.sp,
                    fontWeight = FontWeight.Bold,
                )
            }

            LanguageSelector(
                selected = language,
                onSelect = onLanguageChange,
            )
        }

        StatusPill(
            dotColor = dotColor,
            label = statusText,
            pulse = shouldPulse,
        )
    }
}

@Composable
private fun BrandMark() {
    Box(
        modifier = Modifier
            .size(34.dp)
            .clip(RoundedCornerShape(8.dp))
            .background(CarbonPalette.Card)
            .border(1.dp, CarbonPalette.Border, RoundedCornerShape(8.dp)),
        contentAlignment = Alignment.Center,
    ) {
        Canvas(modifier = Modifier.size(22.dp)) {
            val cx = size.width / 2f
            val cy = size.height / 2f
            val r = size.minDimension * 0.44f
            val hexPath = Path()
            for (i in 0 until 6) {
                val angle = i * (PI / 3.0) - (PI / 6.0)
                val x = cx + r * cos(angle).toFloat()
                val y = cy + r * sin(angle).toFloat()
                if (i == 0) hexPath.moveTo(x, y) else hexPath.lineTo(x, y)
            }
            hexPath.close()
            drawPath(
                path = hexPath,
                color = CarbonPalette.Copper,
                style = Stroke(width = 2.2.dp.toPx(), join = StrokeJoin.Round),
            )
            drawCircle(
                color = CarbonPalette.CopperHighlight,
                radius = size.minDimension * 0.14f,
                center = Offset(cx, cy),
            )
        }
    }
}

@Composable
private fun LanguageSelector(
    selected: AppLanguage,
    onSelect: (AppLanguage) -> Unit,
) {
    Row(
        modifier = Modifier
            .clip(RoundedCornerShape(9.dp))
            .background(CarbonPalette.SurfaceSubtle)
            .border(1.dp, CarbonPalette.Border, RoundedCornerShape(9.dp))
            .padding(2.dp),
        horizontalArrangement = Arrangement.spacedBy(2.dp),
    ) {
        AppLanguage.entries.forEach { lang ->
            val isSelected = lang == selected
            Box(
                modifier = Modifier
                    .clip(RoundedCornerShape(7.dp))
                    .background(if (isSelected) CarbonPalette.Copper else Color.Transparent)
                    .clickable { onSelect(lang) }
                    .padding(horizontal = 10.dp, vertical = 5.dp),
                contentAlignment = Alignment.Center,
            ) {
                Text(
                    text = lang.label,
                    color = if (isSelected) CarbonPalette.Background else CarbonPalette.TextSecondary,
                    fontSize = 12.sp,
                    fontWeight = FontWeight.SemiBold,
                )
            }
        }
    }
}

@Composable
private fun StatusPill(
    dotColor: Color,
    label: String,
    pulse: Boolean,
) {
    val haloAlpha = if (pulse) {
        val transition = rememberInfiniteTransition(label = "statusPulse")
        val animated by transition.animateFloat(
            initialValue = 0.15f,
            targetValue = 0.45f,
            animationSpec = infiniteRepeatable(
                animation = tween(durationMillis = 900),
                repeatMode = RepeatMode.Reverse,
            ),
            label = "haloAlpha",
        )
        animated
    } else {
        0f
    }

    Row(
        modifier = Modifier
            .clip(RoundedCornerShape(999.dp))
            .background(CarbonPalette.SurfaceSubtle)
            .border(1.dp, CarbonPalette.Border, RoundedCornerShape(999.dp))
            .padding(horizontal = 12.dp, vertical = 6.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Box(
            modifier = Modifier.size(12.dp),
            contentAlignment = Alignment.Center,
        ) {
            if (pulse) {
                Box(
                    modifier = Modifier
                        .size(12.dp)
                        .clip(CircleShape)
                        .background(dotColor.copy(alpha = haloAlpha)),
                )
            }
            Box(
                modifier = Modifier
                    .size(7.dp)
                    .clip(CircleShape)
                    .background(dotColor),
            )
        }
        Text(
            text = label,
            color = CarbonPalette.TextPrimary,
            fontSize = 13.sp,
            fontWeight = FontWeight.Medium,
        )
    }
}

@Composable
private fun BatteryOptimizationCard(
    strings: AppStrings,
    onRequestBatteryExemption: () -> Unit,
) {
    CarbonCard(
        backgroundColor = CarbonPalette.StatusAmber.copy(alpha = 0.10f),
        borderColor = CarbonPalette.StatusAmber.copy(alpha = 0.40f),
    ) {
        Text(
            text = strings.batteryTitle,
            color = CarbonPalette.StatusAmber,
            fontSize = 14.sp,
            fontWeight = FontWeight.SemiBold,
        )
        Spacer(modifier = Modifier.height(4.dp))
        Text(
            text = strings.batteryBody,
            color = CarbonPalette.TextPrimary,
            fontSize = 12.5.sp,
            lineHeight = 18.sp,
        )
        Spacer(modifier = Modifier.height(10.dp))
        OutlinedButton(
            onClick = onRequestBatteryExemption,
            shape = RoundedCornerShape(9.dp),
            border = BorderStroke(1.dp, CarbonPalette.StatusAmber.copy(alpha = 0.65f)),
            colors = ButtonDefaults.outlinedButtonColors(
                containerColor = CarbonPalette.Card,
                contentColor = CarbonPalette.StatusAmber,
            ),
            contentPadding = PaddingValues(horizontal = 14.dp, vertical = 8.dp),
        ) {
            Text(
                text = strings.batteryAction,
                fontSize = 13.sp,
                fontWeight = FontWeight.SemiBold,
            )
        }
    }
}

@Composable
private fun NotificationPermissionCard(
    strings: AppStrings,
    onOpenNotificationSettings: () -> Unit,
) {
    CarbonCard(
        backgroundColor = CarbonPalette.SurfaceSubtle,
        borderColor = CarbonPalette.Border,
    ) {
        Text(
            text = strings.notificationsDisabledTitle,
            color = CarbonPalette.TextPrimary,
            fontSize = 13.5.sp,
            fontWeight = FontWeight.SemiBold,
        )
        Spacer(modifier = Modifier.height(4.dp))
        Text(
            text = strings.notificationsDisabledBody,
            color = CarbonPalette.TextSecondary,
            fontSize = 12.sp,
            lineHeight = 17.sp,
        )
        Spacer(modifier = Modifier.height(10.dp))
        OutlinedButton(
            onClick = onOpenNotificationSettings,
            shape = RoundedCornerShape(9.dp),
            border = BorderStroke(1.dp, CarbonPalette.Copper.copy(alpha = 0.55f)),
            colors = ButtonDefaults.outlinedButtonColors(
                containerColor = CarbonPalette.Card,
                contentColor = CarbonPalette.CopperHighlight,
            ),
            contentPadding = PaddingValues(horizontal = 14.dp, vertical = 7.dp),
        ) {
            Text(
                text = strings.notificationsDisabledAction,
                fontSize = 12.5.sp,
                fontWeight = FontWeight.SemiBold,
            )
        }
    }
}

@Composable
private fun IdleSection(
    strings: AppStrings,
    startEnabled: Boolean,
    onStartHost: () -> Unit,
) {
    CarbonCard {
        Text(
            text = strings.idleTitle,
            color = CarbonPalette.TextPrimary,
            fontSize = 17.sp,
            fontWeight = FontWeight.SemiBold,
        )
        Spacer(modifier = Modifier.height(14.dp))

        StepRow(number = "1", text = strings.idleStep1)
        Spacer(modifier = Modifier.height(10.dp))
        StepRow(number = "2", text = strings.idleStep2)
        Spacer(modifier = Modifier.height(10.dp))
        StepRow(number = "3", text = strings.idleStep3)

        Spacer(modifier = Modifier.height(18.dp))

        CopperPrimaryButton(
            label = strings.startHostButton,
            confirmed = false,
            enabled = startEnabled,
            onClick = onStartHost,
        )
    }
}

@Composable
private fun AdvancedSettingsCard(
    expanded: Boolean,
    onToggleExpanded: () -> Unit,
    editable: Boolean,
    localPortInput: String,
    activeLocalPort: Int,
    validation: LocalPortValidation,
    strings: AppStrings,
    onLocalPortInputChange: (String) -> Unit,
) {
    val badgePort = if (editable) {
        (validation as? LocalPortValidation.Custom)?.port ?: 0
    } else {
        activeLocalPort
    }

    Column(
        modifier = Modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(14.dp))
            .background(CarbonPalette.Card)
            .border(1.dp, CarbonPalette.Border, RoundedCornerShape(14.dp)),
    ) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .clickable(onClick = onToggleExpanded)
                .padding(horizontal = 16.dp, vertical = 12.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.SpaceBetween,
        ) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Text(
                    text = if (expanded) "▾" else "▸",
                    color = CarbonPalette.TextSecondary,
                    fontSize = 13.sp,
                    fontWeight = FontWeight.Bold,
                )
                Text(
                    text = strings.advancedSettingsTitle,
                    color = CarbonPalette.TextSecondary,
                    fontSize = 13.sp,
                    fontWeight = FontWeight.SemiBold,
                )
            }

            if (!expanded && badgePort > 0) {
                MetadataBadge(
                    label = "${strings.gamePortBadgePrefix} $badgePort",
                    background = CarbonPalette.Copper.copy(alpha = 0.14f),
                    border = CarbonPalette.Copper.copy(alpha = 0.42f),
                    textColor = CarbonPalette.CopperHighlight,
                )
            }
        }

        AnimatedVisibility(visible = expanded) {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(start = 16.dp, end = 16.dp, bottom = 14.dp),
            ) {
                HorizontalDivider(thickness = 1.dp, color = CarbonPalette.Border)
                Spacer(modifier = Modifier.height(12.dp))

                Text(
                    text = strings.gamePortLabel,
                    color = CarbonPalette.TextPrimary,
                    fontSize = 13.5.sp,
                    fontWeight = FontWeight.Medium,
                )
                Spacer(modifier = Modifier.height(8.dp))

                val isError = editable && validation is LocalPortValidation.Invalid
                val displayedValue = if (editable) {
                    localPortInput
                } else if (activeLocalPort > 0) {
                    activeLocalPort.toString()
                } else {
                    ""
                }

                OutlinedTextField(
                    value = displayedValue,
                    onValueChange = onLocalPortInputChange,
                    enabled = editable,
                    singleLine = true,
                    isError = isError,
                    placeholder = {
                        Text(
                            text = strings.gamePortPlaceholder,
                            color = CarbonPalette.TextSecondary,
                            fontSize = 13.sp,
                        )
                    },
                    keyboardOptions = KeyboardOptions(
                        keyboardType = KeyboardType.Number,
                        imeAction = ImeAction.Done,
                    ),
                    shape = RoundedCornerShape(9.dp),
                    colors = OutlinedTextFieldDefaults.colors(
                        focusedBorderColor = CarbonPalette.Copper,
                        unfocusedBorderColor = CarbonPalette.Border,
                        disabledBorderColor = CarbonPalette.Border,
                        errorBorderColor = CarbonPalette.StatusRed,
                        focusedContainerColor = CarbonPalette.Background,
                        unfocusedContainerColor = CarbonPalette.Background,
                        disabledContainerColor = CarbonPalette.SurfaceSubtle,
                        errorContainerColor = CarbonPalette.Background,
                        focusedTextColor = CarbonPalette.TextPrimary,
                        unfocusedTextColor = CarbonPalette.TextPrimary,
                        disabledTextColor = CarbonPalette.TextSecondary,
                        cursorColor = CarbonPalette.Copper,
                    ),
                    modifier = Modifier.fillMaxWidth(),
                )

                Spacer(modifier = Modifier.height(6.dp))
                val (helperText, helperColor) = when {
                    !editable -> strings.gamePortLockedHint to CarbonPalette.TextSecondary
                    isError -> strings.gamePortInvalid to CarbonPalette.StatusRed
                    else -> strings.gamePortHelper to CarbonPalette.TextSecondary
                }
                Text(
                    text = helperText,
                    color = helperColor,
                    fontSize = 12.sp,
                    lineHeight = 17.sp,
                )
            }
        }
    }
}

@Composable
private fun ScanningSection(
    reason: ScanReason,
    activeLocalPort: Int,
    strings: AppStrings,
    onStopHost: () -> Unit,
) {
    CarbonCard {
        if (reason == ScanReason.WORLD_CLOSED) {
            Box(
                modifier = Modifier
                    .fillMaxWidth()
                    .clip(RoundedCornerShape(9.dp))
                    .background(CarbonPalette.StatusAmber.copy(alpha = 0.12f))
                    .border(
                        1.dp,
                        CarbonPalette.StatusAmber.copy(alpha = 0.45f),
                        RoundedCornerShape(9.dp),
                    )
                    .padding(12.dp),
            ) {
                Text(
                    text = strings.worldClosedNotice,
                    color = CarbonPalette.StatusAmber,
                    fontSize = 13.sp,
                    lineHeight = 19.sp,
                )
            }
            Spacer(modifier = Modifier.height(14.dp))
        }

        if (activeLocalPort > 0) {
            Box(
                modifier = Modifier
                    .fillMaxWidth()
                    .clip(RoundedCornerShape(9.dp))
                    .background(CarbonPalette.StatusAmber.copy(alpha = 0.10f))
                    .border(
                        1.dp,
                        CarbonPalette.StatusAmber.copy(alpha = 0.42f),
                        RoundedCornerShape(9.dp),
                    )
                    .padding(12.dp),
            ) {
                Text(
                    text = strings.customPortScanningNotice(activeLocalPort),
                    color = CarbonPalette.StatusAmber,
                    fontSize = 12.5.sp,
                    lineHeight = 18.sp,
                )
            }
            Spacer(modifier = Modifier.height(14.dp))
        }

        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            CircularProgressIndicator(
                modifier = Modifier.size(20.dp),
                strokeWidth = 2.4.dp,
                color = CarbonPalette.Copper,
                trackColor = CarbonPalette.Border,
            )
            Text(
                text = strings.scanningTitle,
                color = CarbonPalette.TextPrimary,
                fontSize = 16.sp,
                fontWeight = FontWeight.SemiBold,
            )
        }

        Spacer(modifier = Modifier.height(10.dp))
        Text(
            text = strings.scanningBody,
            color = CarbonPalette.TextSecondary,
            fontSize = 13.5.sp,
            lineHeight = 20.sp,
        )

        Spacer(modifier = Modifier.height(12.dp))
        Box(
            modifier = Modifier
                .fillMaxWidth()
                .clip(RoundedCornerShape(9.dp))
                .background(CarbonPalette.SurfaceSubtle)
                .border(1.dp, CarbonPalette.Border, RoundedCornerShape(9.dp))
                .padding(12.dp),
        ) {
            Text(
                text = strings.scanningTip,
                color = CarbonPalette.TextSecondary,
                fontSize = 12.5.sp,
                lineHeight = 18.sp,
            )
        }

        Spacer(modifier = Modifier.height(16.dp))
        SecondaryStopButton(
            label = strings.stopButton,
            onClick = onStopHost,
        )
    }
}

@Composable
private fun ConnectingSection(
    strings: AppStrings,
    onStopHost: () -> Unit,
) {
    CarbonCard {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            CircularProgressIndicator(
                modifier = Modifier.size(20.dp),
                strokeWidth = 2.4.dp,
                color = CarbonPalette.Copper,
                trackColor = CarbonPalette.Border,
            )
            Text(
                text = strings.connectingTitle,
                color = CarbonPalette.TextPrimary,
                fontSize = 16.sp,
                fontWeight = FontWeight.SemiBold,
            )
        }
        Spacer(modifier = Modifier.height(8.dp))
        Text(
            text = strings.connectingBody,
            color = CarbonPalette.TextSecondary,
            fontSize = 13.5.sp,
            lineHeight = 20.sp,
        )
        Spacer(modifier = Modifier.height(16.dp))
        SecondaryStopButton(
            label = strings.stopButton,
            onClick = onStopHost,
        )
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun ActiveSection(
    info: HostUiState.Active,
    strings: AppStrings,
    copiedActive: Boolean,
    onCopyAddress: () -> Unit,
    onTogglePublic: (Boolean) -> Unit,
    onApplyPublicPassword: (String?) -> Unit,
    onStopHost: () -> Unit,
) {
    var sharePasswordEnabled by remember(info.publicAddress, info.isPublic, info.passwordRequired) {
        mutableStateOf(!info.publicPassword.isNullOrEmpty())
    }
    var passwordDraft by remember(info.publicAddress) {
        mutableStateOf(info.publicPassword.orEmpty())
    }

    LaunchedEffect(info.isPublic, info.passwordRequired) {
        if (!info.isPublic || !info.passwordRequired) {
            sharePasswordEnabled = false
            passwordDraft = ""
        }
    }

    // 1. Hero Address Card
    CarbonCard(
        borderColor = CarbonPalette.Copper.copy(alpha = 0.45f),
    ) {
        Text(
            text = strings.addressSection,
            color = CarbonPalette.CopperHighlight,
            fontSize = 11.5.sp,
            fontWeight = FontWeight.Bold,
            letterSpacing = 0.6.sp,
        )
        Spacer(modifier = Modifier.height(8.dp))

        Box(
            modifier = Modifier
                .fillMaxWidth()
                .clip(RoundedCornerShape(10.dp))
                .background(CarbonPalette.Background)
                .border(1.dp, CarbonPalette.Border, RoundedCornerShape(10.dp))
                .padding(horizontal = 14.dp, vertical = 14.dp),
            contentAlignment = Alignment.Center,
        ) {
            Text(
                text = info.publicAddress,
                color = CarbonPalette.TextPrimary,
                fontFamily = FontFamily.Monospace,
                fontSize = 22.sp,
                fontWeight = FontWeight.Bold,
                textAlign = TextAlign.Center,
            )
        }

        Spacer(modifier = Modifier.height(8.dp))
        Text(
            text = strings.addressHint,
            color = CarbonPalette.TextSecondary,
            fontSize = 12.5.sp,
        )
        Spacer(modifier = Modifier.height(12.dp))

        CopperPrimaryButton(
            label = if (copiedActive) strings.copiedButton else strings.copyButton,
            confirmed = copiedActive,
            onClick = onCopyAddress,
        )
    }

    // 2. World Info Card
    CarbonCard {
        Text(
            text = strings.worldSection,
            color = CarbonPalette.TextSecondary,
            fontSize = 11.5.sp,
            fontWeight = FontWeight.Bold,
            letterSpacing = 0.6.sp,
        )
        Spacer(modifier = Modifier.height(6.dp))

        Text(
            text = info.worldName.ifBlank { strings.defaultWorldName },
            color = CarbonPalette.TextPrimary,
            fontSize = 17.sp,
            fontWeight = FontWeight.SemiBold,
        )
        Spacer(modifier = Modifier.height(8.dp))

        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.spacedBy(16.dp),
        ) {
            if (info.hostName.isNotBlank()) {
                Row(horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                    Text(
                        text = "${strings.hostLabel}:",
                        color = CarbonPalette.TextSecondary,
                        fontSize = 13.sp,
                    )
                    Text(
                        text = info.hostName,
                        color = CarbonPalette.TextPrimary,
                        fontSize = 13.sp,
                        fontWeight = FontWeight.SemiBold,
                    )
                }
            }

            Row(horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                Text(
                    text = "${strings.playersLabel}:",
                    color = CarbonPalette.TextSecondary,
                    fontSize = 13.sp,
                )
                val playersText = if (info.maxPlayers > 0) {
                    "${info.players}/${info.maxPlayers}"
                } else {
                    info.activePeers.toString()
                }
                Text(
                    text = playersText,
                    color = CarbonPalette.TextPrimary,
                    fontSize = 13.sp,
                    fontWeight = FontWeight.SemiBold,
                )
            }
        }

        if (info.activePeers > 0) {
            Spacer(modifier = Modifier.height(4.dp))
            Row(horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                Text(
                    text = "${strings.connectedFriendsLabel}:",
                    color = CarbonPalette.TextSecondary,
                    fontSize = 12.5.sp,
                )
                Text(
                    text = info.activePeers.toString(),
                    color = CarbonPalette.StatusGreen,
                    fontSize = 12.5.sp,
                    fontWeight = FontWeight.SemiBold,
                )
            }
        }

        Spacer(modifier = Modifier.height(10.dp))

        FlowRow(
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            if (info.passwordRequired) {
                MetadataBadge(
                    label = strings.passwordYes,
                    background = CarbonPalette.StatusAmber.copy(alpha = 0.14f),
                    border = CarbonPalette.StatusAmber.copy(alpha = 0.42f),
                    textColor = CarbonPalette.StatusAmber,
                )
            } else {
                MetadataBadge(
                    label = strings.passwordNo,
                    background = CarbonPalette.StatusGreen.copy(alpha = 0.14f),
                    border = CarbonPalette.StatusGreen.copy(alpha = 0.42f),
                    textColor = CarbonPalette.StatusGreen,
                )
            }

            if (info.gameVersion.isNotBlank()) {
                MetadataBadge(
                    label = "SC ${info.gameVersion}",
                    background = CarbonPalette.SurfaceSubtle,
                    border = CarbonPalette.Border,
                    textColor = CarbonPalette.TextSecondary,
                )
            }
        }
    }

    // 3. Public Visibility & Optional Shared Password Card
    CarbonCard {
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.SpaceBetween,
        ) {
            Text(
                text = strings.visibilityTitle,
                color = CarbonPalette.TextPrimary,
                fontSize = 15.sp,
                fontWeight = FontWeight.SemiBold,
                modifier = Modifier
                    .weight(1f)
                    .padding(end = 12.dp),
            )
            Switch(
                checked = info.isPublic,
                onCheckedChange = { checked ->
                    if (!checked) {
                        sharePasswordEnabled = false
                        passwordDraft = ""
                    }
                    onTogglePublic(checked)
                },
                colors = SwitchDefaults.colors(
                    checkedThumbColor = CarbonPalette.Background,
                    checkedTrackColor = CarbonPalette.Copper,
                    uncheckedThumbColor = CarbonPalette.TextPrimary,
                    uncheckedTrackColor = CarbonPalette.SurfaceSubtle,
                    uncheckedBorderColor = CarbonPalette.Border,
                ),
            )
        }

        Spacer(modifier = Modifier.height(4.dp))
        Text(
            text = strings.visibilitySubtitle,
            color = CarbonPalette.TextSecondary,
            fontSize = 12.5.sp,
            lineHeight = 18.sp,
        )
        Spacer(modifier = Modifier.height(10.dp))

        if (info.isPublic) {
            MetadataBadge(
                label = strings.visibilityPublicBadge,
                background = CarbonPalette.Copper.copy(alpha = 0.16f),
                border = CarbonPalette.Copper.copy(alpha = 0.45f),
                textColor = CarbonPalette.CopperHighlight,
            )
        } else {
            MetadataBadge(
                label = strings.visibilityPrivateBadge,
                background = CarbonPalette.SurfaceSubtle,
                border = CarbonPalette.Border,
                textColor = CarbonPalette.TextSecondary,
            )
        }

        if (info.isPublic && info.passwordRequired) {
            Spacer(modifier = Modifier.height(14.dp))
            HorizontalDivider(thickness = 1.dp, color = CarbonPalette.Border)
            Spacer(modifier = Modifier.height(12.dp))

            Row(
                modifier = Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.SpaceBetween,
            ) {
                Text(
                    text = strings.sharePasswordTitle,
                    color = CarbonPalette.TextPrimary,
                    fontSize = 14.sp,
                    fontWeight = FontWeight.Medium,
                    modifier = Modifier
                        .weight(1f)
                        .padding(end = 12.dp),
                )
                Switch(
                    checked = sharePasswordEnabled,
                    onCheckedChange = { enabled ->
                        sharePasswordEnabled = enabled
                        if (!enabled) {
                            onApplyPublicPassword(null)
                        }
                    },
                    colors = SwitchDefaults.colors(
                        checkedThumbColor = CarbonPalette.Background,
                        checkedTrackColor = CarbonPalette.Copper,
                        uncheckedThumbColor = CarbonPalette.TextPrimary,
                        uncheckedTrackColor = CarbonPalette.SurfaceSubtle,
                        uncheckedBorderColor = CarbonPalette.Border,
                    ),
                )
            }

            if (sharePasswordEnabled) {
                Spacer(modifier = Modifier.height(10.dp))
                val trimmed = passwordDraft.trim()
                val applyEnabled = trimmed.isNotEmpty()

                Row(
                    modifier = Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    OutlinedTextField(
                        value = passwordDraft,
                        onValueChange = { next ->
                            if (next.length <= MAX_PASSWORD_INPUT_CHARS) {
                                passwordDraft = next
                            }
                        },
                        singleLine = true,
                        placeholder = {
                            Text(
                                text = strings.sharePasswordHint,
                                color = CarbonPalette.TextSecondary,
                                fontSize = 13.sp,
                            )
                        },
                        keyboardOptions = KeyboardOptions(imeAction = ImeAction.Done),
                        keyboardActions = KeyboardActions(
                            onDone = {
                                if (applyEnabled) {
                                    onApplyPublicPassword(trimmed)
                                }
                            },
                        ),
                        shape = RoundedCornerShape(9.dp),
                        colors = OutlinedTextFieldDefaults.colors(
                            focusedBorderColor = CarbonPalette.Copper,
                            unfocusedBorderColor = CarbonPalette.Border,
                            focusedContainerColor = CarbonPalette.Background,
                            unfocusedContainerColor = CarbonPalette.Background,
                            focusedTextColor = CarbonPalette.TextPrimary,
                            unfocusedTextColor = CarbonPalette.TextPrimary,
                            cursorColor = CarbonPalette.Copper,
                        ),
                        modifier = Modifier.weight(1f),
                    )

                    Button(
                        onClick = { onApplyPublicPassword(trimmed) },
                        enabled = applyEnabled,
                        shape = RoundedCornerShape(9.dp),
                        colors = ButtonDefaults.buttonColors(
                            containerColor = CarbonPalette.Copper,
                            contentColor = CarbonPalette.Background,
                            disabledContainerColor = CarbonPalette.SurfaceSubtle,
                            disabledContentColor = CarbonPalette.TextSecondary,
                        ),
                        contentPadding = PaddingValues(horizontal = 16.dp, vertical = 14.dp),
                    ) {
                        Text(
                            text = strings.sharePasswordApply,
                            fontSize = 13.5.sp,
                            fontWeight = FontWeight.SemiBold,
                        )
                    }
                }

                Spacer(modifier = Modifier.height(8.dp))
                Text(
                    text = strings.sharePasswordWarning,
                    color = CarbonPalette.StatusAmber,
                    fontSize = 12.sp,
                    lineHeight = 17.sp,
                )

                if (!info.publicPassword.isNullOrEmpty()) {
                    Spacer(modifier = Modifier.height(8.dp))
                    MetadataBadge(
                        label = strings.sharePasswordSynced,
                        background = CarbonPalette.StatusGreen.copy(alpha = 0.14f),
                        border = CarbonPalette.StatusGreen.copy(alpha = 0.42f),
                        textColor = CarbonPalette.StatusGreen,
                    )
                }
            }
        }
    }

    // 4. Bottom Stop Action
    SecondaryStopButton(
        label = strings.stopButton,
        onClick = onStopHost,
    )
}

@Composable
private fun ErrorSection(
    state: HostUiState.Error,
    retryEnabled: Boolean,
    strings: AppStrings,
    onRetry: () -> Unit,
    onStop: () -> Unit,
) {
    val (title, body) = strings.errorCopy(state.code)
    CarbonCard {
        Text(
            text = title,
            color = CarbonPalette.StatusRed,
            fontSize = 16.sp,
            fontWeight = FontWeight.SemiBold,
        )
        Spacer(modifier = Modifier.height(8.dp))
        Text(
            text = body,
            color = CarbonPalette.TextSecondary,
            fontSize = 13.5.sp,
            lineHeight = 20.sp,
        )
        Spacer(modifier = Modifier.height(16.dp))
        CopperPrimaryButton(
            label = strings.retryButton,
            confirmed = false,
            enabled = retryEnabled,
            onClick = onRetry,
        )
        Spacer(modifier = Modifier.height(8.dp))
        SecondaryStopButton(
            label = strings.stopButton,
            onClick = onStop,
        )
    }
}

@Composable
private fun CarbonCard(
    backgroundColor: Color = CarbonPalette.Card,
    borderColor: Color = CarbonPalette.Border,
    content: @Composable () -> Unit,
) {
    Column(
        modifier = Modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(14.dp))
            .background(backgroundColor)
            .border(1.dp, borderColor, RoundedCornerShape(14.dp))
            .padding(16.dp),
    ) {
        content()
    }
}

@Composable
private fun StepRow(
    number: String,
    text: String,
) {
    Row(
        verticalAlignment = Alignment.Top,
        horizontalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        Box(
            modifier = Modifier
                .size(24.dp)
                .clip(CircleShape)
                .background(CarbonPalette.Copper.copy(alpha = 0.15f))
                .border(1.dp, CarbonPalette.Copper.copy(alpha = 0.5f), CircleShape),
            contentAlignment = Alignment.Center,
        ) {
            Text(
                text = number,
                color = CarbonPalette.CopperHighlight,
                fontSize = 12.sp,
                fontWeight = FontWeight.Bold,
            )
        }
        Text(
            text = text,
            color = CarbonPalette.TextPrimary,
            fontSize = 14.sp,
            lineHeight = 20.sp,
            modifier = Modifier.padding(top = 1.dp),
        )
    }
}

@Composable
private fun CopperPrimaryButton(
    label: String,
    confirmed: Boolean,
    enabled: Boolean = true,
    onClick: () -> Unit,
) {
    Button(
        onClick = onClick,
        enabled = enabled,
        modifier = Modifier
            .fillMaxWidth()
            .height(48.dp),
        shape = RoundedCornerShape(11.dp),
        colors = ButtonDefaults.buttonColors(
            containerColor = if (confirmed) CarbonPalette.StatusGreen else CarbonPalette.Copper,
            contentColor = CarbonPalette.Background,
            disabledContainerColor = CarbonPalette.SurfaceSubtle,
            disabledContentColor = CarbonPalette.TextSecondary,
        ),
    ) {
        Text(
            text = label,
            fontSize = 15.sp,
            fontWeight = FontWeight.Bold,
        )
    }
}

@Composable
private fun SecondaryStopButton(
    label: String,
    onClick: () -> Unit,
) {
    OutlinedButton(
        onClick = onClick,
        modifier = Modifier
            .fillMaxWidth()
            .height(44.dp),
        shape = RoundedCornerShape(11.dp),
        border = BorderStroke(1.dp, CarbonPalette.Border),
        colors = ButtonDefaults.outlinedButtonColors(
            containerColor = CarbonPalette.SurfaceSubtle,
            contentColor = CarbonPalette.TextPrimary,
        ),
    ) {
        Text(
            text = label,
            fontSize = 14.sp,
            fontWeight = FontWeight.SemiBold,
        )
    }
}

@Composable
private fun MetadataBadge(
    label: String,
    background: Color,
    border: Color,
    textColor: Color,
) {
    Box(
        modifier = Modifier
            .clip(RoundedCornerShape(7.dp))
            .background(background)
            .border(1.dp, border, RoundedCornerShape(7.dp))
            .padding(horizontal = 10.dp, vertical = 4.dp),
    ) {
        Text(
            text = label,
            color = textColor,
            fontSize = 12.sp,
            fontWeight = FontWeight.Medium,
        )
    }
}
