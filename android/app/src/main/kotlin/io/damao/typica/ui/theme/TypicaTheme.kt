package io.damao.typica.ui.theme

import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Typography
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.unit.sp
import uniffi.typica_ffi.FfiResolvedTheme
import uniffi.typica_ffi.FfiThemeAppearance

@Immutable
data class TypicaColors(
    val bgPrimary: Color,
    val bgSecondary: Color,
    val bgElevated: Color,
    val bgSelection: Color,
    val fgPrimary: Color,
    val fgSecondary: Color,
    val fgMuted: Color,
    val accent: Color,
    val accentFg: Color,
    val border: Color,
    val error: Color,
    val isDark: Boolean,
)

val LocalTypicaColors = staticCompositionLocalOf {
    TypicaColors(
        bgPrimary = Color(0xFFFFFFFF),
        bgSecondary = Color(0xFFF6F5F1),
        bgElevated = Color(0xFFFFFFFF),
        bgSelection = Color(0xFFE7EFFA),
        fgPrimary = Color(0xFF1D1D1F),
        fgSecondary = Color(0xFF52525B),
        fgMuted = Color(0xFF8E8E93),
        accent = Color(0xFF2563EB),
        accentFg = Color(0xFFFFFFFF),
        border = Color(0xFFE4E4E7),
        error = Color(0xFFDC2626),
        isDark = false,
    )
}

fun parseHexColor(hex: String, fallback: Color): Color {
    val cleaned = hex.trim().removePrefix("#")
    val parsed = cleaned.toLongOrNull(16) ?: return fallback
    val argb = when (cleaned.length) {
        6 -> (0xFF000000L or parsed)
        8 -> parsed
        else -> return fallback
    }
    return Color(argb.toInt())
}

fun FfiResolvedTheme.toTypicaColors(): TypicaColors {
    val isDark = appearance == FfiThemeAppearance.DARK
    val fallbackPrimary = if (isDark) Color(0xFF141416) else Color(0xFFFFFFFF)
    val fallbackFg = if (isDark) Color(0xFFF4F4F5) else Color(0xFF1D1D1F)
    return TypicaColors(
        bgPrimary = parseHexColor(tokens.bgPrimary, fallbackPrimary),
        bgSecondary = parseHexColor(tokens.bgSecondary, fallbackPrimary),
        bgElevated = parseHexColor(tokens.bgElevated, fallbackPrimary),
        bgSelection = parseHexColor(tokens.bgSelection, Color(0xFF2563EB).copy(alpha = 0.18f)),
        fgPrimary = parseHexColor(tokens.fgPrimary, fallbackFg),
        fgSecondary = parseHexColor(tokens.fgSecondary, fallbackFg.copy(alpha = 0.78f)),
        fgMuted = parseHexColor(tokens.fgMuted, fallbackFg.copy(alpha = 0.52f)),
        accent = parseHexColor(tokens.accent, Color(0xFF2563EB)),
        accentFg = parseHexColor(tokens.accentFg, Color.White),
        border = parseHexColor(tokens.border, fallbackFg.copy(alpha = 0.14f)),
        error = parseHexColor(tokens.error, Color(0xFFDC2626)),
        isDark = isDark,
    )
}

@Composable
fun TypicaAppTheme(
    resolvedTheme: FfiResolvedTheme?,
    content: @Composable () -> Unit,
) {
    val colors = resolvedTheme?.toTypicaColors() ?: LocalTypicaColors.current
    val materialColors = if (colors.isDark) {
        darkColorScheme(
            primary = colors.accent,
            onPrimary = colors.accentFg,
            background = colors.bgPrimary,
            onBackground = colors.fgPrimary,
            surface = colors.bgSecondary,
            onSurface = colors.fgPrimary,
            surfaceVariant = colors.bgElevated,
            onSurfaceVariant = colors.fgSecondary,
            outline = colors.border,
            error = colors.error,
        )
    } else {
        lightColorScheme(
            primary = colors.accent,
            onPrimary = colors.accentFg,
            background = colors.bgPrimary,
            onBackground = colors.fgPrimary,
            surface = colors.bgSecondary,
            onSurface = colors.fgPrimary,
            surfaceVariant = colors.bgElevated,
            onSurfaceVariant = colors.fgSecondary,
            outline = colors.border,
            error = colors.error,
        )
    }

    val baseFontSizeSp = (resolvedTheme?.typography?.fontSize ?: 15.0).toFloat().coerceIn(12f, 24f)
    val lineHeightMultiple = (resolvedTheme?.typography?.lineHeightMultiple ?: 1.5).toFloat().coerceIn(1.1f, 2.2f)
    val typography = Typography(
        bodyLarge = TextStyle(
            fontFamily = FontFamily.SansSerif,
            fontSize = baseFontSizeSp.sp,
            lineHeight = (baseFontSizeSp * lineHeightMultiple).sp,
        ),
        bodyMedium = TextStyle(
            fontFamily = FontFamily.SansSerif,
            fontSize = (baseFontSizeSp * 0.92f).sp,
            lineHeight = (baseFontSizeSp * 0.92f * lineHeightMultiple).sp,
        ),
    )

    CompositionLocalProvider(LocalTypicaColors provides colors) {
        MaterialTheme(
            colorScheme = materialColors,
            typography = typography,
            content = content,
        )
    }
}
