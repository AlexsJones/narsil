package io.github.alexsjones.narsil.ui

import androidx.compose.foundation.isSystemInDarkTheme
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
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.sp

/** The window's colours on the computer (desktop/ui/style.css), so that the two are one application. */
@Immutable
data class Tints(val soft: Color, val faint: Color, val line: Color, val code: Color, val mine: Color, val good: Color, val bad: Color, val busy: Color)

private val light = Tints(Color(0xFF66666B), Color(0xFFA1A1A6), Color(0x17000000), Color(0xFFF5F5F4), Color(0xFFEEF1F6), Color(0xFF2F9E57), Color(0xFFD4453B), Color(0xFFC98A12))
private val dark = Tints(Color(0xFFA2A2A9), Color(0xFF636368), Color(0x1AFFFFFF), Color(0xFF26262A), Color(0xFF2B2F38), Color(0xFF45C376), Color(0xFFFF6B5E), Color(0xFFE5AC3A))

private val LocalTints = staticCompositionLocalOf { light }
val tints: Tints @Composable get() = LocalTints.current

val code = TextStyle(fontFamily = FontFamily.Monospace, fontSize = 12.5.sp, lineHeight = 18.sp)

@Composable
fun NarsilTheme(content: @Composable () -> Unit) {
    val night = isSystemInDarkTheme()
    val accent = if (night) Color(0xFFFF6A55) else Color(0xFFC8301F)
    val colors = if (night) {
        darkColorScheme(
            primary = accent, onPrimary = Color(0xFF2B0A05), background = Color(0xFF1C1C1E), surface = Color(0xFF1C1C1E), onBackground = Color(0xFFECECEE), onSurface = Color(0xFFECECEE),
            onSurfaceVariant = dark.soft, surfaceVariant = Color(0xFF2A2A2D), surfaceContainer = Color(0xFF232326), surfaceContainerLow = Color(0xFF232326), surfaceContainerHigh = Color(0xFF2A2A2D),
            surfaceContainerHighest = Color(0xFF2A2A2D), outline = Color(0xFF55555A), outlineVariant = Color(0xFF38383B), error = dark.bad, secondaryContainer = Color(0xFF3A3A3E), onSecondaryContainer = Color(0xFFECECEE),
        )
    } else {
        lightColorScheme(
            primary = accent, onPrimary = Color.White, background = Color.White, surface = Color.White, onBackground = Color(0xFF1D1D1F), onSurface = Color(0xFF1D1D1F),
            onSurfaceVariant = light.soft, surfaceVariant = Color(0xFFF3F3F2), surfaceContainer = Color(0xFFF6F6F5), surfaceContainerLow = Color(0xFFF8F8F7), surfaceContainerHigh = Color(0xFFF3F3F2),
            surfaceContainerHighest = Color(0xFFEDEDEC), outline = Color(0xFFB5B5BA), outlineVariant = Color(0xFFE3E3E3), error = light.bad, secondaryContainer = Color(0xFFE9E9E8), onSecondaryContainer = Color(0xFF1D1D1F),
        )
    }
    val base = Typography()
    val type = base.copy(
        titleLarge = base.titleLarge.copy(fontSize = 20.sp, fontWeight = FontWeight.SemiBold),
        titleMedium = base.titleMedium.copy(fontWeight = FontWeight.SemiBold),
        bodyLarge = base.bodyLarge.copy(fontSize = 16.sp, lineHeight = 23.sp, letterSpacing = 0.sp),
        bodyMedium = base.bodyMedium.copy(letterSpacing = 0.sp),
    )
    CompositionLocalProvider(LocalTints provides if (night) dark else light) { MaterialTheme(colors, typography = type, content = content) }
}
