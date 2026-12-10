package app.shell.ui

import androidx.compose.material3.ColorScheme
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Shapes
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.foundation.shape.RoundedCornerShape

/**
 * Design tokens (UI-002). Screens read these rather than Material defaults so
 * the IDE look can change without touching every composable.
 */
@Immutable
public data class Tokens(
    val spaceXs: Dp = 4.dp,
    val spaceS: Dp = 8.dp,
    val spaceM: Dp = 12.dp,
    val spaceL: Dp = 16.dp,
    val spaceXl: Dp = 24.dp,
    val radiusS: Dp = 6.dp,
    val radiusM: Dp = 10.dp,
    /** Minimum touch target (section 5.3). */
    val minTarget: Dp = 48.dp,
    val paneMinWidth: Dp = 280.dp,
    val railWidth: Dp = 80.dp,
    /** Animations are skipped when the OS asks for reduced motion (UI-021). */
    val reducedMotion: Boolean = false,
)

public val LocalTokens: androidx.compose.runtime.ProvidableCompositionLocal<Tokens> = staticCompositionLocalOf { Tokens() }

/** Themes shipped by default (UI-022). */
public enum class ThemeMode { Light, Dark, HighContrast }

private val Ink = Color(0xFF1B1F24)
private val Accent = Color(0xFF3B6FD8)
private val AccentDark = Color(0xFF8FB0FF)

private val light = lightColorScheme(
    primary = Accent,
    onPrimary = Color.White,
    secondary = Color(0xFF5A6370),
    tertiary = Color(0xFF0F7B6C),
    background = Color(0xFFF7F8FA),
    surface = Color(0xFFFFFFFF),
    surfaceVariant = Color(0xFFEDEFF3),
    onSurface = Ink,
    onSurfaceVariant = Color(0xFF454B55),
    outline = Color(0xFF6E7681),
    error = Color(0xFFB3261E),
    secondaryContainer = Color(0xFFDCE5F8),
    surfaceContainerLowest = Color(0xFFFFFFFF),
    surfaceContainerLow = Color(0xFFF7F8FA),
    surfaceContainer = Color(0xFFF1F3F6),
    surfaceContainerHigh = Color(0xFFEBEEF2),
    surfaceContainerHighest = Color(0xFFE5E8ED),
)

private val dark = darkColorScheme(
    primary = AccentDark,
    onPrimary = Color(0xFF0B1B3F),
    secondary = Color(0xFFB4BCC8),
    tertiary = Color(0xFF6FD3C2),
    background = Color(0xFF111418),
    surface = Color(0xFF171B20),
    surfaceVariant = Color(0xFF232830),
    onSurface = Color(0xFFE3E6EB),
    onSurfaceVariant = Color(0xFFB9C0CA),
    outline = Color(0xFF8B949E),
    error = Color(0xFFFF8A80),
    secondaryContainer = Color(0xFF2B3A55),
    surfaceContainerLowest = Color(0xFF0D1014),
    surfaceContainerLow = Color(0xFF151920),
    surfaceContainer = Color(0xFF1A1F26),
    surfaceContainerHigh = Color(0xFF20262E),
    surfaceContainerHighest = Color(0xFF272D36),
)

/** Pure black and white with saturated accents: well past WCAG 2.2 AA (UI-021). */
private val highContrast = darkColorScheme(
    primary = Color(0xFFFFE14D),
    onPrimary = Color.Black,
    secondary = Color.White,
    tertiary = Color(0xFF7DF9FF),
    background = Color.Black,
    surface = Color.Black,
    surfaceVariant = Color(0xFF1A1A1A),
    onSurface = Color.White,
    onSurfaceVariant = Color.White,
    outline = Color.White,
    error = Color(0xFFFF6E6E),
    secondaryContainer = Color(0xFF333300),
    surfaceContainerLowest = Color.Black,
    surfaceContainerLow = Color.Black,
    surfaceContainer = Color(0xFF0A0A0A),
    surfaceContainerHigh = Color(0xFF141414),
    surfaceContainerHighest = Color(0xFF1E1E1E),
)

public fun colorsFor(mode: ThemeMode): ColorScheme = when (mode) {
    ThemeMode.Light -> light
    ThemeMode.Dark -> dark
    ThemeMode.HighContrast -> highContrast
}

/** Theme root. `fontScale` multiplies the platform setting (UI-021 tests run at 2.0). */
@Composable
public fun ShellTheme(mode: ThemeMode = ThemeMode.Dark, fontScale: Float = 1f, tokens: Tokens = Tokens(), content: @Composable () -> Unit) {
    val base = LocalDensity.current
    CompositionLocalProvider(
        LocalTokens provides tokens,
        LocalDensity provides Density(base.density, base.fontScale * fontScale),
    ) {
        MaterialTheme(
            colorScheme = colorsFor(mode),
            shapes = Shapes(small = RoundedCornerShape(tokens.radiusS), medium = RoundedCornerShape(tokens.radiusM)),
            content = content,
        )
    }
}
