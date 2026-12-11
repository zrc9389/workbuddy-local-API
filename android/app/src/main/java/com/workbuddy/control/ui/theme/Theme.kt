package com.workbuddy.control.ui.theme

import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.LocalContentColor
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.graphics.Color
import com.workbuddy.control.model.PaletteFamily

private val ErrorLight = Color(0xFFBA1A1A)
private val ErrorContainerLight = Color(0xFFFFDAD6)
private val OnErrorContainerLight = Color(0xFF410002)
private val ErrorDark = Color(0xFFFFB4AB)
private val ErrorContainerDark = Color(0xFF93000A)
private val OnErrorContainerDark = Color(0xFFFFDAD6)
private val OnErrorLight = Color(0xFFFFFFFF)
private val OnErrorDark = Color(0xFF690005)

internal fun extendedColors(palette: PaletteFamily, darkTheme: Boolean): WorkBuddyExtendedColors =
    when (palette) {
        PaletteFamily.AURORA_CYAN -> if (darkTheme) AuroraCyanDarkExtended else AuroraCyanLightExtended
        PaletteFamily.COBALT_BLUE -> if (darkTheme) CobaltBlueDarkExtended else CobaltBlueLightExtended
        PaletteFamily.AMBER -> if (darkTheme) AmberDarkExtended else AmberLightExtended
        PaletteFamily.LAVENDER -> if (darkTheme) LavenderDarkExtended else LavenderLightExtended
    }

@Composable
fun WorkBuddyTheme(
    palette: PaletteFamily = PaletteFamily.AURORA_CYAN,
    darkTheme: Boolean = false,
    content: @Composable () -> Unit,
) {
    val ext = extendedColors(palette, darkTheme)
    val scheme = when (palette) {
        PaletteFamily.AURORA_CYAN -> if (darkTheme) {
            darkColorScheme(
                primary = CyanDarkPrimary,
                onPrimary = CyanDarkOnPrimary,
                primaryContainer = CyanDarkPrimaryContainer,
                onPrimaryContainer = CyanDarkOnPrimaryContainer,
                secondary = CyanDarkSecondary,
                secondaryContainer = CyanDarkSecondaryContainer,
                onSecondaryContainer = CyanDarkOnSecondaryContainer,
                tertiary = CyanDarkTertiary,
                tertiaryContainer = CyanDarkTertiaryContainer,
                onTertiaryContainer = CyanDarkOnTertiaryContainer,
                background = ext.pageBg,
                onBackground = Color(0xFFDDE6E4),
                surface = ext.cardBg,
                onSurface = Color(0xFFDDE6E4),
                surfaceVariant = ext.surfaceContainer,
                onSurfaceVariant = Color(0xFFB7C3C0),
                surfaceContainer = ext.surfaceContainer,
                surfaceContainerHigh = ext.surfaceHigh,
                surfaceContainerHighest = ext.surfaceHighest,
                surfaceContainerLow = ext.cardBg,
                outline = ext.cardBorder,
                outlineVariant = ext.cardBorder,
                error = ErrorDark,
                onError = OnErrorDark,
                errorContainer = ErrorContainerDark,
                onErrorContainer = OnErrorContainerDark,
            )
        } else {
            lightColorScheme(
                primary = CyanPrimary,
                onPrimary = CyanOnPrimary,
                primaryContainer = CyanPrimaryContainer,
                onPrimaryContainer = CyanOnPrimaryContainer,
                secondary = CyanSecondary,
                secondaryContainer = CyanSecondaryContainer,
                onSecondaryContainer = CyanOnSecondaryContainer,
                tertiary = CyanTertiary,
                tertiaryContainer = CyanTertiaryContainer,
                onTertiaryContainer = CyanOnTertiaryContainer,
                background = ext.pageBg,
                onBackground = Color(0xFF17201F),
                surface = ext.cardBg,
                onSurface = Color(0xFF17201F),
                surfaceVariant = ext.surfaceContainer,
                onSurfaceVariant = Color(0xFF56615F),
                surfaceContainer = ext.surfaceContainer,
                surfaceContainerHigh = ext.surfaceHigh,
                surfaceContainerHighest = ext.surfaceHighest,
                surfaceContainerLow = ext.cardBg,
                outline = ext.cardBorder,
                outlineVariant = ext.cardBorder,
                error = ErrorLight,
                onError = OnErrorLight,
                errorContainer = ErrorContainerLight,
                onErrorContainer = OnErrorContainerLight,
            )
        }

        PaletteFamily.COBALT_BLUE -> if (darkTheme) {
            darkColorScheme(
                primary = BlueDarkPrimary,
                onPrimary = BlueDarkOnPrimary,
                primaryContainer = BlueDarkPrimaryContainer,
                onPrimaryContainer = BlueDarkOnPrimaryContainer,
                secondary = BlueDarkSecondary,
                secondaryContainer = BlueDarkSecondaryContainer,
                onSecondaryContainer = BlueDarkOnSecondaryContainer,
                tertiary = BlueDarkTertiary,
                tertiaryContainer = BlueDarkTertiaryContainer,
                onTertiaryContainer = BlueDarkOnTertiaryContainer,
                background = ext.pageBg,
                onBackground = Color(0xFFDDE6E4),
                surface = ext.cardBg,
                onSurface = Color(0xFFDDE6E4),
                surfaceVariant = ext.surfaceContainer,
                onSurfaceVariant = Color(0xFFB7C3C0),
                surfaceContainer = ext.surfaceContainer,
                surfaceContainerHigh = ext.surfaceHigh,
                surfaceContainerHighest = ext.surfaceHighest,
                surfaceContainerLow = ext.cardBg,
                outline = ext.cardBorder,
                outlineVariant = ext.cardBorder,
                error = ErrorDark,
                onError = OnErrorDark,
                errorContainer = ErrorContainerDark,
                onErrorContainer = OnErrorContainerDark,
            )
        } else {
            lightColorScheme(
                primary = BluePrimary,
                onPrimary = BlueOnPrimary,
                primaryContainer = BluePrimaryContainer,
                onPrimaryContainer = BlueOnPrimaryContainer,
                secondary = BlueSecondary,
                secondaryContainer = BlueSecondaryContainer,
                onSecondaryContainer = BlueOnSecondaryContainer,
                tertiary = BlueTertiary,
                tertiaryContainer = BlueTertiaryContainer,
                onTertiaryContainer = BlueOnTertiaryContainer,
                background = ext.pageBg,
                onBackground = Color(0xFF17201F),
                surface = ext.cardBg,
                onSurface = Color(0xFF17201F),
                surfaceVariant = ext.surfaceContainer,
                onSurfaceVariant = Color(0xFF56615F),
                surfaceContainer = ext.surfaceContainer,
                surfaceContainerHigh = ext.surfaceHigh,
                surfaceContainerHighest = ext.surfaceHighest,
                surfaceContainerLow = ext.cardBg,
                outline = ext.cardBorder,
                outlineVariant = ext.cardBorder,
                error = ErrorLight,
                onError = OnErrorLight,
                errorContainer = ErrorContainerLight,
                onErrorContainer = OnErrorContainerLight,
            )
        }

        PaletteFamily.AMBER -> if (darkTheme) {
            darkColorScheme(
                primary = AmberDarkPrimary,
                onPrimary = AmberDarkOnPrimary,
                primaryContainer = AmberDarkPrimaryContainer,
                onPrimaryContainer = AmberDarkOnPrimaryContainer,
                secondary = AmberDarkSecondary,
                secondaryContainer = AmberDarkSecondaryContainer,
                onSecondaryContainer = AmberDarkOnSecondaryContainer,
                tertiary = AmberDarkTertiary,
                tertiaryContainer = AmberDarkTertiaryContainer,
                onTertiaryContainer = AmberDarkOnTertiaryContainer,
                background = ext.pageBg,
                onBackground = Color(0xFFE8E1D8),
                surface = ext.cardBg,
                onSurface = Color(0xFFE8E1D8),
                surfaceVariant = ext.surfaceContainer,
                onSurfaceVariant = Color(0xFFC9C0B4),
                surfaceContainer = ext.surfaceContainer,
                surfaceContainerHigh = ext.surfaceHigh,
                surfaceContainerHighest = ext.surfaceHighest,
                surfaceContainerLow = ext.cardBg,
                outline = ext.cardBorder,
                outlineVariant = ext.cardBorder,
                error = ErrorDark,
                onError = OnErrorDark,
                errorContainer = ErrorContainerDark,
                onErrorContainer = OnErrorContainerDark,
            )
        } else {
            lightColorScheme(
                primary = AmberPrimary,
                onPrimary = AmberOnPrimary,
                primaryContainer = AmberPrimaryContainer,
                onPrimaryContainer = AmberOnPrimaryContainer,
                secondary = AmberSecondary,
                secondaryContainer = AmberSecondaryContainer,
                onSecondaryContainer = AmberOnSecondaryContainer,
                tertiary = AmberTertiary,
                tertiaryContainer = AmberTertiaryContainer,
                onTertiaryContainer = AmberOnTertiaryContainer,
                background = ext.pageBg,
                onBackground = Color(0xFF201A12),
                surface = ext.cardBg,
                onSurface = Color(0xFF201A12),
                surfaceVariant = ext.surfaceContainer,
                onSurfaceVariant = Color(0xFF655C50),
                surfaceContainer = ext.surfaceContainer,
                surfaceContainerHigh = ext.surfaceHigh,
                surfaceContainerHighest = ext.surfaceHighest,
                surfaceContainerLow = ext.cardBg,
                outline = ext.cardBorder,
                outlineVariant = ext.cardBorder,
                error = ErrorLight,
                onError = OnErrorLight,
                errorContainer = ErrorContainerLight,
                onErrorContainer = OnErrorContainerLight,
            )
        }

        PaletteFamily.LAVENDER -> if (darkTheme) {
            darkColorScheme(
                primary = LavenderDarkPrimary,
                onPrimary = LavenderDarkOnPrimary,
                primaryContainer = LavenderDarkPrimaryContainer,
                onPrimaryContainer = LavenderDarkOnPrimaryContainer,
                secondary = LavenderDarkSecondary,
                secondaryContainer = LavenderDarkSecondaryContainer,
                onSecondaryContainer = LavenderDarkOnSecondaryContainer,
                tertiary = LavenderDarkTertiary,
                tertiaryContainer = LavenderDarkTertiaryContainer,
                onTertiaryContainer = LavenderDarkOnTertiaryContainer,
                background = ext.pageBg,
                onBackground = Color(0xFFE7E0ED),
                surface = ext.cardBg,
                onSurface = Color(0xFFE7E0ED),
                surfaceVariant = ext.surfaceContainer,
                onSurfaceVariant = Color(0xFFC7BFD1),
                surfaceContainer = ext.surfaceContainer,
                surfaceContainerHigh = ext.surfaceHigh,
                surfaceContainerHighest = ext.surfaceHighest,
                surfaceContainerLow = ext.cardBg,
                outline = ext.cardBorder,
                outlineVariant = ext.cardBorder,
                error = ErrorDark,
                onError = OnErrorDark,
                errorContainer = ErrorContainerDark,
                onErrorContainer = OnErrorContainerDark,
            )
        } else {
            lightColorScheme(
                primary = LavenderPrimary,
                onPrimary = LavenderOnPrimary,
                primaryContainer = LavenderPrimaryContainer,
                onPrimaryContainer = LavenderOnPrimaryContainer,
                secondary = LavenderSecondary,
                secondaryContainer = LavenderSecondaryContainer,
                onSecondaryContainer = LavenderOnSecondaryContainer,
                tertiary = LavenderTertiary,
                tertiaryContainer = LavenderTertiaryContainer,
                onTertiaryContainer = LavenderOnTertiaryContainer,
                background = ext.pageBg,
                onBackground = Color(0xFF1F1A25),
                surface = ext.cardBg,
                onSurface = Color(0xFF1F1A25),
                surfaceVariant = ext.surfaceContainer,
                onSurfaceVariant = Color(0xFF625B6B),
                surfaceContainer = ext.surfaceContainer,
                surfaceContainerHigh = ext.surfaceHigh,
                surfaceContainerHighest = ext.surfaceHighest,
                surfaceContainerLow = ext.cardBg,
                outline = ext.cardBorder,
                outlineVariant = ext.cardBorder,
                error = ErrorLight,
                onError = OnErrorLight,
                errorContainer = ErrorContainerLight,
                onErrorContainer = OnErrorContainerLight,
            )
        }
    }

    CompositionLocalProvider(
        LocalWorkBuddyColors provides ext,
        LocalContentColor provides scheme.onSurface,
    ) {
        MaterialTheme(
            colorScheme = scheme,
            typography = WorkBuddyTypography,
            content = content,
        )
    }
}
