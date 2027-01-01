package io.github.alexsjones.narsil.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.LinkAnnotation
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.TextLinkStyles
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.withLink
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.dp

private sealed interface Part {
    data class Para(val text: String) : Part
    data class Head(val text: String) : Part
    data class Bullet(val mark: String, val depth: Int, val text: String) : Part
    data class Fence(val text: String) : Part
}

/** The markdown a model writes in: enough of it to read well. What is not known is shown as it was written. */
private fun parts(text: String): List<Part> {
    val out = ArrayList<Part>()
    val para = StringBuilder()
    fun flush() { if (para.isNotBlank()) out += Part.Para(para.toString().trim()); para.clear() }
    val bullet = Regex("""^(\s*)([-*+]|\d+[.)])\s+(.*)$""")
    val lines = text.lines()
    var i = 0
    while (i < lines.size) {
        val line = lines[i++]
        val bare = line.trimStart()
        val item = bullet.find(line)
        when {
            bare.startsWith("```") -> {
                flush()
                val inside = ArrayList<String>()
                while (i < lines.size && !lines[i].trimStart().startsWith("```")) inside += lines[i++]
                i++
                out += Part.Fence(inside.joinToString("\n"))
            }
            // A table keeps its columns in letters of one width.
            bare.startsWith("|") -> {
                flush()
                val rows = arrayListOf(bare)
                while (i < lines.size && lines[i].trimStart().startsWith("|")) rows += lines[i++].trimStart()
                out += Part.Fence(rows.joinToString("\n"))
            }
            bare.isEmpty() -> flush()
            Regex("^#{1,6} ").containsMatchIn(bare) -> { flush(); out += Part.Head(bare.trimStart('#').trim()) }
            item != null -> {
                flush()
                val (space, mark, said) = item.destructured
                out += Part.Bullet(if (mark[0].isDigit()) mark else "•", space.length / 2, said)
            }
            else -> { if (para.isNotEmpty()) para.append('\n'); para.append(line) }
        }
    }
    flush()
    return out
}

private val inline = Regex("""`([^`]+)`|\*\*(.+?)\*\*|\[([^]]+)]\((https?://[^)\s]+)\)|(https?://[^\s)>]+)|(?<![\w*])\*([^*\n]+)\*(?![\w*])""")

private fun spans(text: String, codeBack: Color, link: Color): AnnotatedString = buildAnnotatedString {
    var at = 0
    val links = TextLinkStyles(SpanStyle(color = link))
    for (m in inline.findAll(text)) {
        append(text.substring(at, m.range.first))
        at = m.range.last + 1
        val (mono, bold, name, url, bareUrl, italic) = m.destructured
        when {
            mono.isNotEmpty() -> withStyle(SpanStyle(fontFamily = FontFamily.Monospace, background = codeBack)) { append(mono) }
            bold.isNotEmpty() -> withStyle(SpanStyle(fontWeight = FontWeight.SemiBold)) { append(bold) }
            url.isNotEmpty() -> withLink(LinkAnnotation.Url(url, links)) { append(name) }
            bareUrl.isNotEmpty() -> withLink(LinkAnnotation.Url(bareUrl, links)) { append(bareUrl) }
            else -> withStyle(SpanStyle(fontStyle = FontStyle.Italic)) { append(italic) }
        }
    }
    append(text.substring(at))
}

@Composable
fun Markdown(text: String, modifier: Modifier = Modifier) {
    val parts = remember(text) { parts(text) }
    val (back, link) = tints.code to MaterialTheme.colorScheme.primary
    val body = MaterialTheme.typography.bodyLarge
    Column(modifier, verticalArrangement = Arrangement.spacedBy(9.dp)) {
        for (p in parts) when (p) {
            is Part.Para -> Text(remember(p, back) { spans(p.text, back, link) }, style = body)
            is Part.Head -> Text(remember(p, back) { spans(p.text, back, link) }, style = body, fontWeight = FontWeight.SemiBold, modifier = Modifier.padding(top = 4.dp))
            is Part.Bullet -> Row(Modifier.padding(start = (p.depth.coerceAtMost(4) * 14).dp)) {
                Text(p.mark, style = body, color = tints.soft, modifier = Modifier.width(22.dp))
                Text(remember(p, back) { spans(p.text, back, link) }, style = body)
            }
            is Part.Fence -> Box(Modifier.fillMaxWidth().background(back, RoundedCornerShape(8.dp)).horizontalScroll(rememberScrollState()).padding(10.dp)) { Text(p.text, style = code, softWrap = false) }
        }
    }
}
