package io.github.alexsjones.narsil.ui

import androidx.annotation.DrawableRes
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Button
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.LocalContentColor
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import io.github.alexsjones.narsil.core.Approval

@Composable
fun Act(@DrawableRes icon: Int, says: String, modifier: Modifier = Modifier, enabled: Boolean = true, tint: Color? = null, onClick: () -> Unit) {
    IconButton(onClick, modifier, enabled = enabled) {
        Icon(painterResource(icon), says, Modifier.size(22.dp), tint = (tint ?: LocalContentColor.current).let { if (enabled) it else it.copy(alpha = 0.35f) })
    }
}

/** A light: what it means is said for whoever cannot see it. */
@Composable
fun Dot(color: Color, says: String, pulsing: Boolean = false, size: Dp = 8.dp, modifier: Modifier = Modifier) {
    val alpha = if (pulsing && motion()) {
        rememberInfiniteTransition(label = "dot").animateFloat(1f, 0.3f, infiniteRepeatable(tween(800), RepeatMode.Reverse), label = "dot").value
    } else 1f
    Box(modifier.size(size).alpha(alpha).background(color, CircleShape).semantics { contentDescription = says })
}

/** Whether things may move: not for somebody who has turned animations off. */
@Composable
private fun motion(): Boolean {
    val context = LocalContext.current
    return android.provider.Settings.Global.getFloat(context.contentResolver, android.provider.Settings.Global.ANIMATOR_DURATION_SCALE, 1f) > 0f
}

/** A question from the agent, with its yes and its no. What would be run is shown whole. */
@Composable
fun ApprovalCard(a: Approval, where: String?, onAnswer: (Boolean) -> Unit, modifier: Modifier = Modifier, onOpen: (() -> Unit)? = null) {
    Surface(onClick = onOpen ?: {}, modifier = modifier.fillMaxWidth(), enabled = onOpen != null, shape = RoundedCornerShape(14.dp), color = tints.busy.copy(alpha = 0.12f)) {
        Column(Modifier.padding(14.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                Dot(tints.busy, "Waiting for you")
                val who = a.askedBy ?: a.agent
                Text(if (who == null) "May it use ${a.tool}?" else "$who asks: may it use ${a.tool}?", fontWeight = FontWeight.SemiBold, style = MaterialTheme.typography.bodyMedium)
            }
            if (!where.isNullOrBlank()) Text(where, style = MaterialTheme.typography.bodySmall, color = tints.soft, modifier = Modifier.padding(top = 2.dp))
            Box(Modifier.padding(top = 10.dp).fillMaxWidth().heightIn(max = 220.dp).background(MaterialTheme.colorScheme.background, RoundedCornerShape(8.dp)).verticalScroll(rememberScrollState()).padding(10.dp)) {
                SelectionContainer { Text(a.summary, style = code) }
            }
            Spacer(Modifier.height(10.dp))
            Row(horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                OutlinedButton({ onAnswer(false) }, Modifier.weight(1f)) { Text("Deny") }
                Button({ onAnswer(true) }, Modifier.weight(1f)) { Text("Allow") }
            }
        }
    }
}

/** How long ago, in as few letters as a list has room for. */
fun ago(then: Long, now: Long = System.currentTimeMillis() / 1000): String {
    val d = (now - then).coerceAtLeast(0)
    return when {
        d < 60 -> "now"
        d < 3600 -> "${d / 60}m"
        d < 86_400 -> "${d / 3600}h"
        else -> "${d / 86_400}d"
    }
}
