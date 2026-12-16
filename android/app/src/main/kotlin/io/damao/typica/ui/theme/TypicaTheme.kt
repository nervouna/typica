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
    val bgCursorLine: Color = bgSecondary,
    val bgHover: Color = bgSelection,
    val borderFocus: Color = accent,
    val success: Color = Color(0xFF15803D),
    val warning: Color = Color(0xFFB45309),
    val info: Color = Color(0xFF0284C7),
)

@Immutable
data class TypicaTypographyTokens(
    val proseFontStack: String = "New York, Charter, Georgia, serif",
    val uiFontStack: String = "-apple-system, BlinkMacSystemFont, Inter, sans-serif",
    val monoFontStack: String = "JetBrains Mono, SF Mono, Menlo, monospace",
    val cjkFallbackFontStack: String = "PingFang SC, Hiragino Sans, Noto Sans CJK SC, sans-serif",
    val proseFontFamily: FontFamily = FontFamily.Serif,
    val uiFontFamily: FontFamily = FontFamily.SansSerif,
    val monoFontFamily: FontFamily = FontFamily.Monospace,
    val fontSizeSp: Float = 16f,
    val lineHeightMultiple: Float = 1.6f,
    val paragraphSpacingDp: Float = 12f,
    val letterSpacingSp: Float = 0f,
    val maxLineWidthChars: Int = 72,
    val cjkLatinAutoSpacing: Boolean = true,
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

val LocalTypicaTypography = staticCompositionLocalOf {
    TypicaTypographyTokens()
}

fun parseHexColor(hex: String, fallback: Color): Color {
    val cleaned = hex.trim().removePrefix("#")
    val parsed = cleaned.toLongOrNull(16) ?: return fallback
    val argb = when (cleaned.length) {
        3 -> {
            val r = (parsed shr 8) and 0xF
            val g = (parsed shr 4) and 0xF
            val b = parsed and 0xF
            (0xFFL shl 24) or ((r * 0x11L) shl 16) or ((g * 0x11L) shl 8) or (b * 0x11L)
        }
        6 -> (0xFF000000L or parsed)
        8 -> {
            val r = (parsed shr 24) and 0xFF
            val g = (parsed shr 16) and 0xFF
            val b = (parsed shr 8) and 0xFF
            val a = parsed and 0xFF
            (a shl 24) or (r shl 16) or (g shl 8) or b
        }
        else -> return fallback
    }
    return Color(argb.toInt())
}

fun resolveComposeFontFamily(stack: String, defaultFamily: FontFamily): FontFamily {
    val lowered = stack.lowercase()
    return when {
        "mono" in lowered || "jetbrains" in lowered || "menlo" in lowered || "consolas" in lowered || "courier" in lowered ->
            FontFamily.Monospace
        "serif" in lowered && "sans-serif" !in lowered ||
            "georgia" in lowered || "charter" in lowered || "new york" in lowered || "mincho" in lowered || "songti" in lowered ->
            FontFamily.Serif
        "sans" in lowered || "inter" in lowered || "roboto" in lowered || "sf pro" in lowered ->
            FontFamily.SansSerif
        else -> defaultFamily
    }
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
        bgCursorLine = parseHexColor(tokens.bgCursorLine, fallbackPrimary),
        bgHover = parseHexColor(tokens.bgHover, fallbackPrimary),
        borderFocus = parseHexColor(tokens.borderFocus, Color(0xFF2563EB)),
        success = parseHexColor(tokens.success, if (isDark) Color(0xFF4ADE80) else Color(0xFF15803D)),
        warning = parseHexColor(tokens.warning, if (isDark) Color(0xFFFBBF24) else Color(0xFFB45309)),
        info = parseHexColor(tokens.info, if (isDark) Color(0xFF38BDF8) else Color(0xFF0284C7)),
    )
}

fun FfiResolvedTheme.toTypicaTypography(): TypicaTypographyTokens {
    return TypicaTypographyTokens(
        proseFontStack = typography.proseFont,
        uiFontStack = typography.uiFont,
        monoFontStack = typography.monoFont,
        cjkFallbackFontStack = typography.cjkFallbackFont,
        proseFontFamily = resolveComposeFontFamily(typography.proseFont, FontFamily.Serif),
        uiFontFamily = resolveComposeFontFamily(typography.uiFont, FontFamily.SansSerif),
        monoFontFamily = resolveComposeFontFamily(typography.monoFont, FontFamily.Monospace),
        fontSizeSp = typography.fontSize.toFloat().coerceIn(8f, 72f),
        lineHeightMultiple = typography.lineHeightMultiple.toFloat().coerceIn(1f, 3.5f),
        paragraphSpacingDp = typography.paragraphSpacing.toFloat().coerceIn(0f, 64f),
        letterSpacingSp = typography.letterSpacing.toFloat().coerceIn(-2f, 10f),
        maxLineWidthChars = typography.maxLineWidthChars.toInt().coerceIn(20, 240),
        cjkLatinAutoSpacing = typography.cjkLatinAutoSpacing,
    )
}

@Composable
fun TypicaAppTheme(
    resolvedTheme: FfiResolvedTheme?,
    content: @Composable () -> Unit,
) {
    val colors = resolvedTheme?.toTypicaColors() ?: LocalTypicaColors.current
    val typoTokens = resolvedTheme?.toTypicaTypography() ?: LocalTypicaTypography.current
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

    val baseFontSizeSp = typoTokens.fontSizeSp.coerceIn(12f, 24f)
    val lineHeightMultiple = typoTokens.lineHeightMultiple.coerceIn(1.1f, 2.4f)
    val letterSp = typoTokens.letterSpacingSp.sp
    val typography = Typography(
        bodyLarge = TextStyle(
            fontFamily = typoTokens.uiFontFamily,
            fontSize = baseFontSizeSp.sp,
            lineHeight = (baseFontSizeSp * lineHeightMultiple).sp,
            letterSpacing = letterSp,
        ),
        bodyMedium = TextStyle(
            fontFamily = typoTokens.uiFontFamily,
            fontSize = (baseFontSizeSp * 0.92f).sp,
            lineHeight = (baseFontSizeSp * 0.92f * lineHeightMultiple).sp,
            letterSpacing = letterSp,
        ),
        bodySmall = TextStyle(
            fontFamily = typoTokens.uiFontFamily,
            fontSize = (baseFontSizeSp * 0.82f).sp,
            lineHeight = (baseFontSizeSp * 0.82f * lineHeightMultiple).sp,
            letterSpacing = letterSp,
        ),
    )

    CompositionLocalProvider(
        LocalTypicaColors provides colors,
        LocalTypicaTypography provides typoTokens,
    ) {
        MaterialTheme(
            colorScheme = materialColors,
            typography = typography,
            content = content,
        )
    }
}
