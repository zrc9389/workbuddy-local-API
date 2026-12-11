package com.workbuddy.control.ui.theme

import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.graphics.Color

data class WorkBuddyExtendedColors(
    val pageBg: Color,
    val cardBg: Color,
    val surfaceContainer: Color,
    val surfaceHigh: Color,
    val surfaceHighest: Color,
    val mintContainer: Color,
    val cardBorder: Color,
    val success: Color,
    val successContainer: Color,
    val warning: Color,
    val warningContainer: Color,
    val onWarningContainer: Color,
    val disabled: Color,
    val disabledContainer: Color,
    val onDisabledContainer: Color,
    val statusOk: Color,
    val statusOkContainer: Color,
    val statusWarn: Color,
    val statusWarnContainer: Color,
    val statusError: Color,
    val statusErrorContainer: Color,
    val statusIdle: Color,
    val statusIdleContainer: Color,
    val heroGradStart: Color,
    val heroGradEnd: Color,
    val usageGradEnd: Color,
    val graphGrid: Color,
)

// Five-step surfaces are opaque by design. Material shadows can otherwise bleed
// through translucent cards and expose rectangular seams inside rounded corners.
internal val AuroraCyanLightExtended = WorkBuddyExtendedColors(
    pageBg = Color(0xFFEFF5F4),
    cardBg = Color(0xFFFFFFFF),
    surfaceContainer = Color(0xFFE1EEEA),
    surfaceHigh = Color(0xFFD6E7E2),
    surfaceHighest = Color(0xFFCADDD8),
    mintContainer = Color(0xFFB6F0EC),
    cardBorder = Color(0x14263A37),
    success = Color(0xFF0F6D4C),
    successContainer = Color(0xFFC2F3D8),
    warning = Color(0xFF78581E),
    warningContainer = Color(0xFFF1E5CE),
    onWarningContainer = Color(0xFF3A2A10),
    disabled = Color(0xFF77807E),
    disabledContainer = Color(0xFFDFE5E3),
    onDisabledContainer = Color(0xFF343B3A),
    statusOk = Color(0xFF0F6D4C),
    statusOkContainer = Color(0xFFC2F3D8),
    statusWarn = Color(0xFF7D5C1E),
    statusWarnContainer = Color(0xFFF1E5CE),
    statusError = Color(0xFFB3261E),
    statusErrorContainer = Color(0xFFFFDAD6),
    statusIdle = Color(0xFF66736F),
    statusIdleContainer = Color(0xFFE3E8E6),
    heroGradStart = Color(0xFFD6F8F5),
    heroGradEnd = Color(0xFFFFFFFF),
    usageGradEnd = Color(0xFFF1F6FF),
    graphGrid = Color(0xFFE4ECEA),
)

internal val AuroraCyanDarkExtended = WorkBuddyExtendedColors(
    pageBg = Color(0xFF0B1211),
    cardBg = Color(0xFF131D1C),
    surfaceContainer = Color(0xFF1A2523),
    surfaceHigh = Color(0xFF22312E),
    surfaceHighest = Color(0xFF2C3D39),
    mintContainer = Color(0xFF1F4B48),
    cardBorder = Color(0x1AE1F4F0),
    success = Color(0xFF73D9A5),
    successContainer = Color(0xFF145536),
    warning = Color(0xFFC8AA6E),
    warningContainer = Color(0xFF423217),
    onWarningContainer = Color(0xFFE0CCA4),
    disabled = Color(0xFF9AA5A2),
    disabledContainer = Color(0xFF303A38),
    onDisabledContainer = Color(0xFFC7D1CE),
    statusOk = Color(0xFF6EE7B7),
    statusOkContainer = Color(0xFF123F2E),
    statusWarn = Color(0xFFCBA964),
    statusWarnContainer = Color(0xFF382B14),
    statusError = Color(0xFFFF7A85),
    statusErrorContainer = Color(0xFF4C141B),
    statusIdle = Color(0xFF94A3B8),
    statusIdleContainer = Color(0xFF2B3440),
    heroGradStart = Color(0xFF0E3534),
    heroGradEnd = Color(0xFF151E1D),
    usageGradEnd = Color(0xFF172227),
    graphGrid = Color(0xFF263330),
)

internal val CobaltBlueLightExtended = WorkBuddyExtendedColors(
    pageBg = Color(0xFFEFF4FB),
    cardBg = Color(0xFFFFFFFF),
    surfaceContainer = Color(0xFFE2EAF7),
    surfaceHigh = Color(0xFFD8E2F2),
    surfaceHighest = Color(0xFFCCD8EC),
    mintContainer = Color(0xFFB6F0EC),
    cardBorder = Color(0x14263A37),
    success = Color(0xFF166C49),
    successContainer = Color(0xFFC4F3D9),
    warning = Color(0xFF78581E),
    warningContainer = Color(0xFFF1E5CE),
    onWarningContainer = Color(0xFF3A2A10),
    disabled = Color(0xFF77807E),
    disabledContainer = Color(0xFFDFE5E3),
    onDisabledContainer = Color(0xFF343B3A),
    statusOk = Color(0xFF0F6D4C),
    statusOkContainer = Color(0xFFC2F3D8),
    statusWarn = Color(0xFF7D5C1E),
    statusWarnContainer = Color(0xFFF1E5CE),
    statusError = Color(0xFFB3261E),
    statusErrorContainer = Color(0xFFFFDAD6),
    statusIdle = Color(0xFF66736F),
    statusIdleContainer = Color(0xFFE3E8E6),
    heroGradStart = Color(0xFFDFE8FB),
    heroGradEnd = Color(0xFFFFFFFF),
    usageGradEnd = Color(0xFFF3F0FF),
    graphGrid = Color(0xFFE4E9F2),
)

internal val CobaltBlueDarkExtended = WorkBuddyExtendedColors(
    pageBg = Color(0xFF0B1211),
    cardBg = Color(0xFF131D1C),
    surfaceContainer = Color(0xFF1A2523),
    surfaceHigh = Color(0xFF22312E),
    surfaceHighest = Color(0xFF2C3D39),
    mintContainer = Color(0xFF1F4B48),
    cardBorder = Color(0x1AAFC8FF),
    success = Color(0xFF72D8A7),
    successContainer = Color(0xFF0E4E35),
    warning = Color(0xFFC8AA6E),
    warningContainer = Color(0xFF423217),
    onWarningContainer = Color(0xFFE0CCA4),
    disabled = Color(0xFF9AA5A2),
    disabledContainer = Color(0xFF2E3949),
    onDisabledContainer = Color(0xFFC7D1DE),
    statusOk = Color(0xFF6EE7B7),
    statusOkContainer = Color(0xFF123F2E),
    statusWarn = Color(0xFFCBA964),
    statusWarnContainer = Color(0xFF382B14),
    statusError = Color(0xFFFF7A85),
    statusErrorContainer = Color(0xFF4C141B),
    statusIdle = Color(0xFF94A3B8),
    statusIdleContainer = Color(0xFF2B3440),
    heroGradStart = Color(0xFF132A4D),
    heroGradEnd = Color(0xFF131C2B),
    usageGradEnd = Color(0xFF182037),
    graphGrid = Color(0xFF25334A),
)

internal val AmberLightExtended = WorkBuddyExtendedColors(
    pageBg = Color(0xFFF7F2EA),
    cardBg = Color(0xFFFFFFFF),
    surfaceContainer = Color(0xFFEEE5D7),
    surfaceHigh = Color(0xFFE5D9C7),
    surfaceHighest = Color(0xFFDACCB7),
    mintContainer = Color(0xFFB6F0EC),
    cardBorder = Color(0x14263A37),
    success = Color(0xFF2F6939),
    successContainer = Color(0xFFBCF1C2),
    warning = Color(0xFF78581E),
    warningContainer = Color(0xFFF1E5CE),
    onWarningContainer = Color(0xFF3A2A10),
    disabled = Color(0xFF77807E),
    disabledContainer = Color(0xFFE6E0D7),
    onDisabledContainer = Color(0xFF3A342B),
    statusOk = Color(0xFF0F6D4C),
    statusOkContainer = Color(0xFFC2F3D8),
    statusWarn = Color(0xFF7D5C1E),
    statusWarnContainer = Color(0xFFF1E5CE),
    statusError = Color(0xFFB3261E),
    statusErrorContainer = Color(0xFFFFDAD6),
    statusIdle = Color(0xFF66736F),
    statusIdleContainer = Color(0xFFE3E8E6),
    heroGradStart = Color(0xFFF4EAD8),
    heroGradEnd = Color(0xFFFFFFFF),
    usageGradEnd = Color(0xFFF3F2E7),
    graphGrid = Color(0xFFECE3D3),
)

internal val AmberDarkExtended = WorkBuddyExtendedColors(
    pageBg = Color(0xFF0B1211),
    cardBg = Color(0xFF131D1C),
    surfaceContainer = Color(0xFF1A2523),
    surfaceHigh = Color(0xFF22312E),
    surfaceHighest = Color(0xFF2C3D39),
    mintContainer = Color(0xFF1F4B48),
    cardBorder = Color(0x1AE8D4BA),
    success = Color(0xFFC4AF74),
    successContainer = Color(0xFF453B19),
    warning = Color(0xFFC8AA6E),
    warningContainer = Color(0xFF423217),
    onWarningContainer = Color(0xFFE0CCA4),
    disabled = Color(0xFFA69D90),
    disabledContainer = Color(0xFF3A3126),
    onDisabledContainer = Color(0xFFD6CBBB),
    statusOk = Color(0xFF6EE7B7),
    statusOkContainer = Color(0xFF123F2E),
    statusWarn = Color(0xFFCBA964),
    statusWarnContainer = Color(0xFF382B14),
    statusError = Color(0xFFFF7A85),
    statusErrorContainer = Color(0xFF4C141B),
    statusIdle = Color(0xFF94A3B8),
    statusIdleContainer = Color(0xFF2B3440),
    heroGradStart = Color(0xFF322714),
    heroGradEnd = Color(0xFF1F1810),
    usageGradEnd = Color(0xFF292218),
    graphGrid = Color(0xFF3A3022),
)

internal val LavenderLightExtended = WorkBuddyExtendedColors(
    pageBg = Color(0xFFF3F0F9),
    cardBg = Color(0xFFFFFFFF),
    surfaceContainer = Color(0xFFEAE4F2),
    surfaceHigh = Color(0xFFDFD7EB),
    surfaceHighest = Color(0xFFD3C9E1),
    mintContainer = Color(0xFFB6F0EC),
    cardBorder = Color(0x14263A37),
    success = Color(0xFF236B4D),
    successContainer = Color(0xFFC0F0DB),
    warning = Color(0xFF78581E),
    warningContainer = Color(0xFFF1E5CE),
    onWarningContainer = Color(0xFF3A2A10),
    disabled = Color(0xFF77807E),
    disabledContainer = Color(0xFFE3DEE8),
    onDisabledContainer = Color(0xFF37313D),
    statusOk = Color(0xFF0F6D4C),
    statusOkContainer = Color(0xFFC2F3D8),
    statusWarn = Color(0xFF7D5C1E),
    statusWarnContainer = Color(0xFFF1E5CE),
    statusError = Color(0xFFB3261E),
    statusErrorContainer = Color(0xFFFFDAD6),
    statusIdle = Color(0xFF66736F),
    statusIdleContainer = Color(0xFFE3E8E6),
    heroGradStart = Color(0xFFEDE5F7),
    heroGradEnd = Color(0xFFFFFFFF),
    usageGradEnd = Color(0xFFF8F3FF),
    graphGrid = Color(0xFFE9E1F0),
)

internal val LavenderDarkExtended = WorkBuddyExtendedColors(
    pageBg = Color(0xFF0B1211),
    cardBg = Color(0xFF131D1C),
    surfaceContainer = Color(0xFF1A2523),
    surfaceHigh = Color(0xFF22312E),
    surfaceHighest = Color(0xFF2C3D39),
    mintContainer = Color(0xFF1F4B48),
    cardBorder = Color(0x1ACFBCFF),
    success = Color(0xFF73D9A5),
    successContainer = Color(0xFF145536),
    warning = Color(0xFFC8AA6E),
    warningContainer = Color(0xFF423217),
    onWarningContainer = Color(0xFFE0CCA4),
    disabled = Color(0xFFA9A1B3),
    disabledContainer = Color(0xFF332D3D),
    onDisabledContainer = Color(0xFFD2CADC),
    statusOk = Color(0xFF6EE7B7),
    statusOkContainer = Color(0xFF123F2E),
    statusWarn = Color(0xFFCBA964),
    statusWarnContainer = Color(0xFF382B14),
    statusError = Color(0xFFFF7A85),
    statusErrorContainer = Color(0xFF4C141B),
    statusIdle = Color(0xFF94A3B8),
    statusIdleContainer = Color(0xFF2B3440),
    heroGradStart = Color(0xFF2B2140),
    heroGradEnd = Color(0xFF1A1523),
    usageGradEnd = Color(0xFF201A2A),
    graphGrid = Color(0xFF30283C),
)

val LocalWorkBuddyColors = staticCompositionLocalOf { AuroraCyanLightExtended }

internal val CyanPrimary = Color(0xFF006A6A)
internal val CyanOnPrimary = Color(0xFFFFFFFF)
internal val CyanPrimaryContainer = Color(0xFFA5F3EF)
internal val CyanOnPrimaryContainer = Color(0xFF002020)
internal val CyanSecondary = Color(0xFF466563)
internal val CyanSecondaryContainer = Color(0xFFDDF0ED)
internal val CyanOnSecondaryContainer = Color(0xFF07201E)
internal val CyanTertiary = Color(0xFF4B607C)
internal val CyanTertiaryContainer = Color(0xFFD4E3FF)
internal val CyanOnTertiaryContainer = Color(0xFF071B34)

internal val CyanDarkPrimary = Color(0xFF83D5D0)
internal val CyanDarkOnPrimary = Color(0xFF003735)
internal val CyanDarkPrimaryContainer = Color(0xFF00504F)
internal val CyanDarkOnPrimaryContainer = Color(0xFFA5F3EF)
internal val CyanDarkSecondary = Color(0xFFAECAC6)
internal val CyanDarkSecondaryContainer = Color(0xFF314B49)
internal val CyanDarkOnSecondaryContainer = Color(0xFFCAE8E3)
internal val CyanDarkTertiary = Color(0xFFB4C7E8)
internal val CyanDarkTertiaryContainer = Color(0xFF334863)
internal val CyanDarkOnTertiaryContainer = Color(0xFFD4E3FF)

internal val BluePrimary = Color(0xFF2F5EAC)
internal val BlueOnPrimary = Color(0xFFFFFFFF)
internal val BluePrimaryContainer = Color(0xFFD8E2FF)
internal val BlueOnPrimaryContainer = Color(0xFF001A41)
internal val BlueSecondary = Color(0xFF545F71)
internal val BlueSecondaryContainer = Color(0xFFDFE9FA)
internal val BlueOnSecondaryContainer = Color(0xFF111C2B)
internal val BlueTertiary = Color(0xFF6C5778)
internal val BlueTertiaryContainer = Color(0xFFF4D9FF)
internal val BlueOnTertiaryContainer = Color(0xFF271431)

internal val BlueDarkPrimary = Color(0xFFADC6FF)
internal val BlueDarkOnPrimary = Color(0xFF002E68)
internal val BlueDarkPrimaryContainer = Color(0xFF164784)
internal val BlueDarkOnPrimaryContainer = Color(0xFFD8E2FF)
internal val BlueDarkSecondary = Color(0xFFBEC6DC)
internal val BlueDarkSecondaryContainer = Color(0xFF3C485B)
internal val BlueDarkOnSecondaryContainer = Color(0xFFD8E3F8)
internal val BlueDarkTertiary = Color(0xFFB4C7E8)
internal val BlueDarkTertiaryContainer = Color(0xFF334863)
internal val BlueDarkOnTertiaryContainer = Color(0xFFD4E3FF)

internal val AmberPrimary = Color(0xFF7A561A)
internal val AmberOnPrimary = Color(0xFFFFFFFF)
internal val AmberPrimaryContainer = Color(0xFFF2E2C8)
internal val AmberOnPrimaryContainer = Color(0xFF35250A)
internal val AmberSecondary = Color(0xFF6F5B3E)
internal val AmberSecondaryContainer = Color(0xFFEDE3D1)
internal val AmberOnSecondaryContainer = Color(0xFF26190A)
internal val AmberTertiary = Color(0xFF58633C)
internal val AmberTertiaryContainer = Color(0xFFDCE8B8)
internal val AmberOnTertiaryContainer = Color(0xFF161E04)

internal val AmberDarkPrimary = Color(0xFFCDA25D)
internal val AmberDarkOnPrimary = Color(0xFF3C2808)
internal val AmberDarkPrimaryContainer = Color(0xFF4C3515)
internal val AmberDarkOnPrimaryContainer = Color(0xFFE6D1AE)
internal val AmberDarkSecondary = Color(0xFFDCC3A2)
internal val AmberDarkSecondaryContainer = Color(0xFF56442C)
internal val AmberDarkOnSecondaryContainer = Color(0xFFF9DFBB)
internal val AmberDarkTertiary = Color(0xFFC4CEA6)
internal val AmberDarkTertiaryContainer = Color(0xFF3E4926)
internal val AmberDarkOnTertiaryContainer = Color(0xFFDCE8B8)

internal val LavenderPrimary = Color(0xFF6750A4)
internal val LavenderOnPrimary = Color(0xFFFFFFFF)
internal val LavenderPrimaryContainer = Color(0xFFEADDFF)
internal val LavenderOnPrimaryContainer = Color(0xFF21005D)
internal val LavenderSecondary = Color(0xFF625B71)
internal val LavenderSecondaryContainer = Color(0xFFEEE6F7)
internal val LavenderOnSecondaryContainer = Color(0xFF1D192B)
internal val LavenderTertiary = Color(0xFF7D5260)
internal val LavenderTertiaryContainer = Color(0xFFFFD8E4)
internal val LavenderOnTertiaryContainer = Color(0xFF31111D)

internal val LavenderDarkPrimary = Color(0xFFCFBCFF)
internal val LavenderDarkOnPrimary = Color(0xFF381E72)
internal val LavenderDarkPrimaryContainer = Color(0xFF4F378B)
internal val LavenderDarkOnPrimaryContainer = Color(0xFFEADDFF)
internal val LavenderDarkSecondary = Color(0xFFCCC2DC)
internal val LavenderDarkSecondaryContainer = Color(0xFF4A4458)
internal val LavenderDarkOnSecondaryContainer = Color(0xFFE8DEF8)
internal val LavenderDarkTertiary = Color(0xFFEFB8C8)
internal val LavenderDarkTertiaryContainer = Color(0xFF633B48)
internal val LavenderDarkOnTertiaryContainer = Color(0xFFFFD8E4)
