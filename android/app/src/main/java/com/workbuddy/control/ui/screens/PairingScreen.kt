package com.workbuddy.control.ui.screens

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.tooling.preview.Preview
import androidx.compose.ui.unit.dp
import com.workbuddy.control.data.ConnectionProbe
import com.workbuddy.control.model.PaletteFamily
import com.workbuddy.control.security.PairingOutcome
import com.workbuddy.control.security.PairingGuardStatus
import com.workbuddy.control.ui.components.BackHeader
import com.workbuddy.control.ui.components.BuddyIcon
import com.workbuddy.control.ui.components.BuddyIconKind
import com.workbuddy.control.ui.components.SoftCard
import com.workbuddy.control.ui.theme.LocalWorkBuddyColors
import com.workbuddy.control.ui.theme.WorkBuddyTheme
import kotlinx.coroutines.launch
import kotlinx.coroutines.delay
import kotlin.math.ceil
import java.util.UUID

@Composable
fun PairingScreen(
    paired: Boolean,
    onBack: () -> Unit,
    onPair: suspend (String, String, String, String?) -> PairingOutcome,
    onBeginNewPairing: () -> Boolean,
    modifier: Modifier = Modifier,
    onPairingStatus: () -> PairingGuardStatus = { PairingGuardStatus(0, false, 0L, 0L, 3) },
    initialEndpoint: String = "",
    initialPin: String? = null,
    onTestConnection: suspend (String, String?) -> ConnectionProbe = { _, _ ->
        ConnectionProbe(false, "未配置连接测试")
    },
    onPaired: () -> Unit = {},
) {
    val initialGuard = remember { onPairingStatus() }
    var code by rememberSaveable { mutableStateOf("") }
    var endpoint by rememberSaveable { mutableStateOf(initialEndpoint) }
    var pin by rememberSaveable { mutableStateOf(initialPin.orEmpty()) }
    var busy by remember { mutableStateOf(false) }
    var testing by remember { mutableStateOf(false) }
    var probe by remember { mutableStateOf<ConnectionProbe?>(null) }
    var outcome by remember { mutableStateOf<PairingOutcome?>(null) }
    var pairingId by rememberSaveable { mutableStateOf("wb-" + UUID.randomUUID().toString().take(8)) }
    var localMessage by rememberSaveable { mutableStateOf<String?>(null) }
    var burned by rememberSaveable { mutableStateOf(initialGuard.burned) }
    var cooldownSeconds by rememberSaveable {
        mutableIntStateOf(((initialGuard.cooldownRemainingMillis + 999) / 1000).toInt())
    }
    val scope = rememberCoroutineScope()
    val primary = MaterialTheme.colorScheme.primary
    LaunchedEffect(burned, cooldownSeconds) {
        if (cooldownSeconds > 0) {
            delay(1_000)
            cooldownSeconds = (cooldownSeconds - 1).coerceAtLeast(0)
        }
    }
    LazyColumn(
        modifier = modifier.fillMaxSize().testTag("Pairing.Screen"),
        contentPadding = PaddingValues(bottom = 28.dp),
    ) {
    item { BackHeader("6 位码配对", onBack) }
        item {
            Column(Modifier.padding(horizontal = 16.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
                SoftCard(
                    shape = RoundedCornerShape(28.dp),
                    brush = Brush.linearGradient(
                        listOf(LocalWorkBuddyColors.current.heroGradStart, LocalWorkBuddyColors.current.cardBg),
                    ),
                ) {
                    Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                        Row(verticalAlignment = Alignment.CenterVertically) {
                            BuddyIcon(BuddyIconKind.LOCK, primary, Modifier.size(22.dp))
                            Spacer(Modifier.width(9.dp))
                            Column(Modifier.weight(1f)) {
                                Text(
                                    if (paired) "本机已配对" else "输入服务端 6 位码",
                                    style = MaterialTheme.typography.titleMedium,
                                    fontWeight = FontWeight.Bold,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                )
                                Text(
                                    if (paired) "已连接 VPS · ${endpoint.ifBlank { "—" }}" else "未连接 VPS",
                                    style = MaterialTheme.typography.labelSmall,
                                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                )
                            }
                        }
                        OutlinedTextField(
                            value = code,
                            onValueChange = { value ->
                                code = value.filter(Char::isDigit).take(6)
                                outcome = null
                            },
                            label = { Text("6 位码") },
                            singleLine = true,
                            visualTransformation = PasswordVisualTransformation(),
                            keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.NumberPassword),
                            modifier = Modifier.fillMaxWidth().testTag("Pairing.Code"),
                        )
                        OutlinedTextField(
                            value = endpoint,
                            onValueChange = { endpoint = it },
                            label = { Text("服务端 HTTPS 地址") },
                            placeholder = { Text("https://your-vps:9443") },
                            singleLine = true,
                            modifier = Modifier.fillMaxWidth().testTag("Pairing.Endpoint"),
                        )
                        OutlinedTextField(
                            value = pin,
                            onValueChange = { pin = it },
                            label = { Text("SPKI SHA-256 钉扎（可选）") },
                            singleLine = true,
                            modifier = Modifier.fillMaxWidth().testTag("Pairing.Pin"),
                        )
                        Surface(
                            onClick = {
                                if (!testing) {
                                    testing = true
                                    probe = null
                                    scope.launch {
                                        probe = onTestConnection(endpoint, pin.takeIf { it.isNotBlank() })
                                        testing = false
                                    }
                                }
                            },
                            enabled = !testing,
                            shape = RoundedCornerShape(50),
                            color = MaterialTheme.colorScheme.secondaryContainer,
                            modifier = Modifier.testTag("Pairing.TestConnection"),
                        ) {
                            Text(
                                if (testing) "正在测试连接…" else "测试连接",
                                style = MaterialTheme.typography.labelMedium,
                                fontWeight = FontWeight.SemiBold,
                                color = MaterialTheme.colorScheme.onSecondaryContainer,
                                modifier = Modifier.padding(horizontal = 14.dp, vertical = 8.dp),
                            )
                        }
                        probe?.let { result ->
                            Text(
                                if (result.ok) {
                                    "连接成功 · 版本 ${result.version} · 协议 ${result.protocol} · TLS ${result.tls}"
                                } else {
                                    "连接失败 · ${result.message}"
                                },
                                style = MaterialTheme.typography.labelMedium,
                color = if (result.ok) LocalWorkBuddyColors.current.statusOk else LocalWorkBuddyColors.current.statusError,
                                modifier = Modifier.testTag("Pairing.Probe"),
                            )
                        }
                        Text(
                            "配对 ID $pairingId",
                            style = MaterialTheme.typography.labelMedium,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                            modifier = Modifier.testTag("Pairing.Id"),
                        )
                    }
                }
                Surface(
                    onClick = {
                        if (!busy) {
                            if (code.length != 6) {
                                localMessage = "请输入 6 位码"
                            } else {
                                busy = true
                                localMessage = null
                                scope.launch {
                                    val result = onPair(pairingId, code, endpoint, pin.takeIf { it.isNotBlank() })
                                    outcome = result
                                    if (result is PairingOutcome.Success) {
                                        busy = false
                                        onPaired()
                                        return@launch
                                    }
                                    if (result is PairingOutcome.Rejected) {
                                        val guard = onPairingStatus()
                                        val guardSeconds = ceil(guard.cooldownRemainingMillis / 1000.0).toInt()

                                        val temporaryRateLimit = result.httpStatus == 429 && !result.burned && !guard.burned
                                        burned = !temporaryRateLimit && (result.burned || guard.burned || guard.failures >= 3 || result.attemptsRemaining <= 0)
                                        cooldownSeconds = maxOf(result.retryAfterSeconds.toInt(), guardSeconds)
                                    }
                                    busy = false
                                }
                            }
                        }
                    },
                    enabled = !busy && !burned && cooldownSeconds == 0,
                    shape = RoundedCornerShape(50),
                    color = primary,
                    modifier = Modifier.testTag("Pairing.Submit"),
                ) {
                    Row(
                        Modifier.fillMaxWidth().padding(vertical = 14.dp),
                        horizontalArrangement = Arrangement.Center,
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        if (busy) {
                            CircularProgressIndicator(Modifier.size(17.dp), color = MaterialTheme.colorScheme.onPrimary, strokeWidth = 2.dp)
                            Spacer(Modifier.width(9.dp))
                        }
                        Text(
                            when {
                                busy -> "正在验证 SPAKE2 证明…"
                                burned -> "配对已锁定"
                                cooldownSeconds > 0 -> "冷却 ${cooldownSeconds}s"
                                else -> "开始配对"
                            },
                            style = MaterialTheme.typography.labelLarge,
                            color = MaterialTheme.colorScheme.onPrimary,
                            fontWeight = FontWeight.SemiBold,
                        )
                    }
                }
                outcome?.let { result ->
                    val message = when (result) {
                        is PairingOutcome.Success -> "配对成功：${result.accountLabel}${result.token?.let { " · Token 已写入 Keystore" } ?: ""}"
                        is PairingOutcome.Rejected -> buildString {
                            append(result.reason)
                            append(" · 剩余 ${result.attemptsRemaining} 次")
                            if (result.burned) append(" · 已烧毁")
                        }
                        is PairingOutcome.Failed -> result.message
                    }
                    SoftCard {
                        Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                            Text(message, style = MaterialTheme.typography.bodyMedium)
                            if (burned) {
                                Surface(
                                    onClick = {
                                        if (onBeginNewPairing()) {
                                            pairingId = "wb-" + UUID.randomUUID().toString().take(8)
                                            code = ""
                                            outcome = null
                                            burned = false
                                            cooldownSeconds = 0
                                            localMessage = null
                                        } else {
                                            localMessage = "冷却尚未结束"
                                        }
                                    },
                                    shape = RoundedCornerShape(50),
                                    color = MaterialTheme.colorScheme.primaryContainer,
                                    modifier = Modifier.testTag("Pairing.Restart"),
                                ) {
                                    Text(
                                        "重新开始",
                                        modifier = Modifier.padding(horizontal = 14.dp, vertical = 8.dp),
                                        style = MaterialTheme.typography.labelMedium,
                                        color = MaterialTheme.colorScheme.onPrimaryContainer,
                                    )
                                }
                            }
                        }
                    }
                }
                if (burned) {
                    SoftCard(
                        containerColor = MaterialTheme.colorScheme.errorContainer,
                        modifier = Modifier.testTag("Pairing.Burned"),
                    ) {
                        Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                            Text("配对会话已销毁", style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.Bold)
                            if (cooldownSeconds > 0) {
                                Text(
                                    "冷却 ${cooldownSeconds}s",
                                    style = MaterialTheme.typography.bodyMedium,
                                    color = MaterialTheme.colorScheme.error,
                                    modifier = Modifier.testTag("Pairing.Cooldown"),
                                )
                            }
                        }
                    }
                } else if (cooldownSeconds > 0) {
                    SoftCard(
                        containerColor = MaterialTheme.colorScheme.secondaryContainer,
                        modifier = Modifier.testTag("Pairing.CooldownCard"),
                    ) {
                        Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                            Text("请求过于频繁", style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.Bold)
                            Text(
                                "冷却 ${cooldownSeconds}s",
                                style = MaterialTheme.typography.bodyMedium,
                                color = MaterialTheme.colorScheme.onSecondaryContainer,
                                modifier = Modifier.testTag("Pairing.Cooldown"),
                            )
                        }
                    }
                }
                localMessage?.let {
                    Text(it, style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.primary)
                }
            }
        }
    }
}

@Preview(name = "6 位码配对 · 浅色", showBackground = true, widthDp = 393, heightDp = 852)
@Composable
fun PairingScreenPreview() {
    WorkBuddyTheme(PaletteFamily.AURORA_CYAN, false) {
        PairingScreen(false, {}, { _, _, _, _ -> PairingOutcome.Failed("preview") }, { true })
    }
}

@Preview(name = "6 位码配对 · 深色", showBackground = true, widthDp = 393, heightDp = 852)
@Composable
fun PairingScreenDarkPreview() {
    WorkBuddyTheme(PaletteFamily.LAVENDER, true) {
        PairingScreen(true, {}, { _, _, _, _ -> PairingOutcome.Failed("preview") }, { true })
    }
}
