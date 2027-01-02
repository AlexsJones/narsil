package io.github.alexsjones.narsil.ui

import android.content.ClipData
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.PickVisualMediaRequest
import androidx.activity.result.contract.ActivityResultContracts.PickMultipleVisualMedia
import androidx.activity.result.contract.ActivityResultContracts.PickVisualMedia
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.InputChip
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.platform.LocalClipboard
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.toClipEntry
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics

import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import io.github.alexsjones.narsil.R
import io.github.alexsjones.narsil.core.Connection
import io.github.alexsjones.narsil.core.Conversation
import io.github.alexsjones.narsil.core.Desk
import io.github.alexsjones.narsil.core.Item
import io.github.alexsjones.narsil.core.ModelChoice
import io.github.alexsjones.narsil.core.NarsilException
import io.github.alexsjones.narsil.core.Picture
import io.github.alexsjones.narsil.picture
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

/** The most of a tool's output that is shown. The rest is on the computer. */
private const val SHOWN = 6000

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun ChatPage(desk: Desk, id: String, onBack: () -> Unit) {
    val open by desk.open.collectAsStateWithLifecycle()
    val connection by desk.connection.collectAsStateWithLifecycle()
    val snack = remember { SnackbarHostState() }
    val c = open?.takeIf { it.session.id == id }
    var menu by remember { mutableStateOf(false) }
    var sheet by rememberSaveable { mutableStateOf<String?>(null) }
    val online = connection is Connection.Online
    Troubles(desk, snack)
    // Deleted, here or at the computer: there is no page to be on.
    val sessions by desk.sessions.collectAsStateWithLifecycle()
    var seen by remember(id) { mutableStateOf(false) }
    LaunchedEffect(c) { if (c != null) seen = true else if (seen && sessions?.none { it.id == id } == true) onBack() }

    Scaffold(
        topBar = {
            Column {
                TopAppBar(
                    navigationIcon = { Act(R.drawable.ic_back, "Back", onClick = onBack) },
                    title = {
                        Column {
                            Text(c?.session?.name.orEmpty(), maxLines = 1, overflow = TextOverflow.Ellipsis, style = MaterialTheme.typography.titleMedium)
                            if (c != null) Text("${c.session.folder} · ${c.session.model.substringAfter('/')}", maxLines = 1, overflow = TextOverflow.Ellipsis, style = MaterialTheme.typography.bodySmall, color = tints.soft)
                        }
                    },
                    actions = {
                        if (c != null) Box {
                            Act(R.drawable.ic_more, "More") { menu = true }
                            DropdownMenu(menu, { menu = false }) {
                                fun pick(what: () -> Unit) = { menu = false; what() }
                                if (c.work.isNotEmpty() || c.helpers.isNotEmpty()) DropdownMenuItem({ Text("Plan and helpers") }, pick { sheet = "work" })
                                if (!c.running && c.goal == null) DropdownMenuItem({ Text("Continue where it stopped") }, pick { desk.resume() }, enabled = online)
                                DropdownMenuItem({ Text("Change model") }, pick { sheet = "model" }, enabled = online)
                                DropdownMenuItem({ Text("Summarise to free up context") }, pick { desk.compact() }, enabled = online && !c.running)
                                if (!c.asks) DropdownMenuItem({ Text("Ask me before commands") }, pick { desk.askFirst() }, enabled = online)
                                HorizontalDivider()
                                DropdownMenuItem({ Text("Rename") }, pick { sheet = "rename" }, enabled = online)
                                DropdownMenuItem({ Text("Delete", color = tints.bad) }, pick { sheet = "delete" }, enabled = online)
                            }
                        }
                    },
                )
                ConnectionLine(connection) { desk.start() }
                c?.goal?.let { GoalLine(it, online, desk::goal) }
            }
        },
        bottomBar = { if (c != null) Composer(id, c.running, online, desk) },
        snackbarHost = { SnackbarHost(snack) },
    ) { inside ->
        if (c == null) Box(Modifier.fillMaxSize().padding(inside), Alignment.Center) { if (connection !is Connection.Refused) CircularProgressIndicator(Modifier.size(28.dp), strokeWidth = 3.dp) }
        else Transcript(c, desk, online, Modifier.padding(inside))
    }
    when (sheet) {
        "model" -> ModelSheet(desk, c?.session?.model.orEmpty()) { sheet = null }
        "work" -> c?.let { WorkSheet(it) { sheet = null } }
        "rename" -> c?.let { RenameDialog(it.session.title, { sheet = null }) { name -> sheet = null; desk.rename(id, name) } }
        "delete" -> c?.let { DeleteDialog(it.session.name, { sheet = null }) { sheet = null; desk.delete(id) } }
    }
}

@Composable
private fun GoalLine(goal: io.github.alexsjones.narsil.core.Goal, online: Boolean, act: (String) -> Unit) {
    Surface(color = MaterialTheme.colorScheme.surfaceContainer) {
        Row(Modifier.fillMaxWidth().padding(start = 16.dp, end = 4.dp), verticalAlignment = Alignment.CenterVertically) {
            Column(Modifier.weight(1f).padding(vertical = 8.dp)) {
                Text("Goal: ${goal.status}", style = MaterialTheme.typography.labelLarge)
                Text(goal.note.ifBlank { goal.objective }, style = MaterialTheme.typography.bodySmall, color = tints.soft, maxLines = 2, overflow = TextOverflow.Ellipsis)
            }
            if (goal.open) {
                if (goal.status == "active") TextButton({ act("pause") }, enabled = online) { Text("Pause") } else TextButton({ act("resume") }, enabled = online) { Text("Resume") }
                TextButton({ act("cancel") }, enabled = online) { Text("Cancel") }
            }
        }
    }
}

@Composable
private fun Transcript(c: Conversation, desk: Desk, online: Boolean, modifier: Modifier) {
    // From the end upwards: the latest is where the page opens and where it stays, until it is scrolled away from.
    val list = rememberLazyListState()
    val items = remember(c) { c.items.asReversed() }
    val atTop by remember { derivedStateOf { (list.layoutInfo.visibleItemsInfo.lastOrNull()?.index ?: 0) >= list.layoutInfo.totalItemsCount - 4 } }
    LaunchedEffect(atTop, c.first) { if (atTop && c.more) desk.earlier() }
    // A list keeps in place what it shows when something is put in before it, which would leave each new
    // reply out of sight. So at the end it is held to the end, and only a finger takes it from there.
    var following by remember { mutableStateOf(true) }
    LaunchedEffect(list) {
        snapshotFlow { list.isScrollInProgress to list.canScrollBackward }.collect { (moving, below) -> if (moving || !below) following = !below }
    }
    val mine = c.sending.size
    LaunchedEffect(mine) { if (mine > 0) { following = true; list.requestScrollToItem(0) } }
    SideEffect { if (following && !list.isScrollInProgress) list.requestScrollToItem(0) }
    val scope = rememberCoroutineScope()
    Box(modifier.fillMaxSize()) {
        LazyColumn(Modifier.fillMaxSize(), list, contentPadding = PaddingValues(16.dp), reverseLayout = true, verticalArrangement = Arrangement.spacedBy(14.dp, Alignment.Bottom)) {
            items(c.approvals, key = { "a" + it.id }) { a -> ApprovalCard(a, null, { desk.answer(a, it) }) }
            if (c.running && c.approvals.isEmpty() && c.writing.isBlank() && items.none { it is Item.Tool && it.running }) item("working") {
                Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) { Dot(tints.busy, "Working", pulsing = true); Text("Working", color = tints.soft, style = MaterialTheme.typography.bodyMedium) }
            }
            items(items, key = { it.key }, contentType = { it::class }) { Shown(it, desk, online && !c.running) }
            if (c.more) item("more") { Box(Modifier.fillMaxWidth(), Alignment.Center) { CircularProgressIndicator(Modifier.size(20.dp), strokeWidth = 2.dp) } }
        }
        if (!following) Surface(Modifier.align(Alignment.BottomCenter).padding(10.dp), shape = CircleShape, color = MaterialTheme.colorScheme.surfaceContainerHighest, shadowElevation = 3.dp) {
            Act(R.drawable.ic_down, "Go to the latest", Modifier.size(40.dp)) { scope.launch { list.animateScrollToItem(0) } }
        }
    }
}

@Composable
private fun Shown(item: Item, desk: Desk, canRetry: Boolean) = when (item) {
    is Item.You -> Column(Modifier.fillMaxWidth().padding(start = 40.dp), horizontalAlignment = Alignment.End) {
        Surface(Modifier.alpha(if (item.sending) 0.55f else 1f), shape = RoundedCornerShape(16.dp), color = tints.mine) {
            Column(Modifier.padding(horizontal = 14.dp, vertical = 9.dp)) {
                item.pictures.forEach { Text("Picture: $it", style = MaterialTheme.typography.bodySmall, color = tints.soft) }
                if (item.text.isNotBlank()) SelectionContainer { Text(item.text, style = MaterialTheme.typography.bodyLarge) }
            }
        }
        // A picture with no text is not offered: empty text would ask for the last unanswered prompt, not this one.
        if (item.text.isNotBlank()) PromptActs(item, canRetry && !item.sending, desk)
    }
    is Item.Reply -> SelectionContainer { Markdown(item.text, Modifier.fillMaxWidth()) }
    is Item.Thought -> Folded("Thinking") { Text(item.text, style = MaterialTheme.typography.bodySmall, fontStyle = FontStyle.Italic, color = tints.soft) }
    is Item.Tool -> ToolLine(item)
    is Item.Note -> Text(item.text, style = MaterialTheme.typography.bodySmall, color = if (item.bad) tints.bad else tints.soft)
    is Item.Divider -> Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
        HorizontalDivider(Modifier.weight(1f)); Text(item.text, style = MaterialTheme.typography.labelSmall, color = tints.soft); HorizontalDivider(Modifier.weight(1f))
    }
}

/** Copy and Retry under a prompt. Visible, not only while a finger is down: a phone has no hover. */
@Composable
private fun PromptActs(item: Item.You, canRetry: Boolean, desk: Desk) {
    var copied by remember(item.key) { mutableStateOf(false) }
    LaunchedEffect(copied) { if (copied) { delay(1300); copied = false } }
    val clip = LocalClipboard.current
    val scope = rememberCoroutineScope()
    Row {
        TextButton({
            scope.launch { clip.setClipEntry(ClipData.newPlainText("prompt", item.text).toClipEntry()); copied = true }
        }, Modifier.semantics { contentDescription = "Copy" }) {
            Text(if (copied) "Copied" else "Copy")
        }
        if (canRetry) TextButton({ desk.resend(item.text) }, Modifier.semantics { contentDescription = "Retry" }) { Text("Retry") }
    }
}

@Composable
private fun Folded(title: String, content: @Composable () -> Unit) {
    var shown by rememberSaveable { mutableStateOf(false) }
    Column {
        Text(title + if (shown) " ▾" else " ▸", Modifier.clip(RoundedCornerShape(6.dp)).clickable(onClickLabel = if (shown) "Hide" else "Show") { shown = !shown }.padding(vertical = 4.dp), style = MaterialTheme.typography.bodySmall, color = tints.soft)
        if (shown) content()
    }
}

@Composable
private fun ToolLine(t: Item.Tool) {
    var shown by rememberSaveable(t.key) { mutableStateOf(false) }
    Surface(Modifier.fillMaxWidth(), shape = RoundedCornerShape(10.dp), color = tints.code) {
        Column(Modifier.clickable(onClickLabel = if (shown) "Hide details" else "Show details") { shown = !shown }.padding(horizontal = 12.dp, vertical = 9.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(9.dp)) {
                when {
                    t.running -> Dot(tints.busy, "Running", pulsing = true, size = 7.dp)
                    t.error -> Dot(tints.bad, "Failed", size = 7.dp)
                    t.output != null -> Dot(tints.good, "Done", size = 7.dp)
                    else -> Dot(tints.faint, "Not finished", size = 7.dp)
                }
                Text(t.name, style = code, fontWeight = FontWeight.Bold)
                Text(t.about, style = code, color = tints.soft, maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f))
            }
            if (shown) {
                Spacer(Modifier.height(8.dp))
                SelectionContainer { Text(t.input.take(SHOWN), style = code) }
                t.output?.let { out ->
                    HorizontalDivider(Modifier.padding(vertical = 8.dp))
                    SelectionContainer { Text(if (out.isBlank()) "(no output)" else if (out.length > SHOWN) out.take(SHOWN) + "\n… the rest is on the computer" else out, style = code, color = if (t.error) tints.bad else tints.soft) }
                }
            }
        }
    }
}

@Composable
private fun Composer(id: String, running: Boolean, online: Boolean, desk: Desk) {
    var text by rememberSaveable(id) { mutableStateOf("") }
    var pictures by remember(id) { mutableStateOf<List<Picture>>(emptyList()) }
    var reading by remember { mutableStateOf(false) }
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val snack = remember { mutableStateOf<String?>(null) }
    val picker = rememberLauncherForActivityResult(PickMultipleVisualMedia(4)) { uris ->
        if (uris.isNotEmpty()) scope.launch {
            reading = true
            val read = uris.mapIndexed { i, uri -> picture(context, uri, "photo-${pictures.size + i + 1}.jpg") }
            pictures = (pictures + read.filterNotNull()).take(4)
            snack.value = if (read.any { it == null }) "A picture could not be read" else null
            reading = false
        }
    }
    Column(Modifier.background(MaterialTheme.colorScheme.background).navigationBarsPadding().imePadding().padding(horizontal = 10.dp, vertical = 8.dp)) {
        snack.value?.let { Text(it, color = tints.bad, style = MaterialTheme.typography.bodySmall, modifier = Modifier.padding(8.dp)) }
        if (pictures.isNotEmpty()) Row(Modifier.padding(horizontal = 6.dp), horizontalArrangement = Arrangement.spacedBy(6.dp)) {
            pictures.forEach { p -> InputChip(false, { pictures = pictures - p }, { Text(p.name.removeSuffix(".jpg")) }, trailingIcon = { androidx.compose.material3.Icon(androidx.compose.ui.res.painterResource(R.drawable.ic_close), "Remove", Modifier.size(16.dp)) }) }
        }
        Surface(shape = RoundedCornerShape(24.dp), color = MaterialTheme.colorScheme.surfaceContainerHigh) {
            Row(verticalAlignment = Alignment.Bottom) {
                Act(R.drawable.ic_picture, "Add pictures", enabled = online && !reading && pictures.size < 4, tint = tints.soft) { picker.launch(PickVisualMediaRequest(PickVisualMedia.ImageOnly)) }
                Box(Modifier.weight(1f).padding(vertical = 13.dp)) {
                    BasicTextField(
                        text, { text = it }, Modifier.fillMaxWidth().heightIn(max = 160.dp).semantics { contentDescription = "Message" },
                        textStyle = MaterialTheme.typography.bodyLarge.copy(color = MaterialTheme.colorScheme.onSurface), cursorBrush = SolidColor(MaterialTheme.colorScheme.primary),
                    )
                    if (text.isEmpty()) Text(if (running) "Add to what it is doing" else "Message narsil", color = tints.soft, style = MaterialTheme.typography.bodyLarge)
                }
                if (running) Act(R.drawable.ic_stop, "Stop", enabled = online, tint = tints.bad) { desk.interrupt() }
                val can = online && !reading && (text.isNotBlank() || pictures.isNotEmpty())
                Box(Modifier.padding(4.dp).size(40.dp).clip(CircleShape).background(if (can) MaterialTheme.colorScheme.primary else androidx.compose.ui.graphics.Color.Transparent), Alignment.Center) {
                    Act(R.drawable.ic_send, "Send", enabled = can, tint = if (can) MaterialTheme.colorScheme.onPrimary else tints.soft) {
                        if (desk.send(text.trim(), pictures)) { text = ""; pictures = emptyList(); snack.value = null }
                    }
                }
            }
        }
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun ModelSheet(desk: Desk, current: String, onDismiss: () -> Unit) {
    var all by remember { mutableStateOf<List<ModelChoice>?>(null) }
    var wrong by remember { mutableStateOf<String?>(null) }
    var query by rememberSaveable { mutableStateOf("") }
    LaunchedEffect(Unit) { try { all = desk.models() } catch (e: NarsilException) { wrong = e.message } }
    ModalBottomSheet(onDismiss) {
        Column(Modifier.padding(horizontal = 20.dp).navigationBarsPadding(), verticalArrangement = Arrangement.spacedBy(10.dp)) {
            Text("Model for this session", style = MaterialTheme.typography.titleLarge)
            OutlinedTextField(query, { query = it }, Modifier.fillMaxWidth(), placeholder = { Text("Search models") }, singleLine = true)
            wrong?.let { Text(it, color = tints.bad) }
            val names = all?.flatMap { p -> p.models.map { "${p.provider}/$it" } }?.filter { it.contains(query.trim(), ignoreCase = true) }
            if (names == null) { if (wrong == null) CircularProgressIndicator(Modifier.size(24.dp), strokeWidth = 2.dp) }
            else LazyColumn(Modifier.heightIn(max = 420.dp)) {
                all.orEmpty().filter { it.error.isNotBlank() }.forEach { p -> item { Text("${p.provider} could not be asked: ${p.error}", color = tints.bad, style = MaterialTheme.typography.bodySmall) } }
                items(names) { name ->
                    Row(Modifier.fillMaxWidth().clickable { desk.setModel(name); onDismiss() }.padding(vertical = 13.dp), verticalAlignment = Alignment.CenterVertically) {
                        Text(name, style = code, modifier = Modifier.weight(1f))
                        if (name == current) androidx.compose.material3.Icon(androidx.compose.ui.res.painterResource(R.drawable.ic_check), "In use", Modifier.size(18.dp), tint = MaterialTheme.colorScheme.primary)
                    }
                }
            }
            Spacer(Modifier.height(12.dp))
        }
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun WorkSheet(c: Conversation, onDismiss: () -> Unit) = ModalBottomSheet(onDismiss) {
    Column(Modifier.padding(horizontal = 20.dp).navigationBarsPadding().verticalScroll(rememberScrollState()), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        if (c.helpers.isNotEmpty()) Text("Helpers", style = MaterialTheme.typography.titleMedium)
        c.helpers.forEach { h ->
            Row(horizontalArrangement = Arrangement.spacedBy(10.dp), verticalAlignment = Alignment.CenterVertically) {
                Dot(when (h.state) { "running" -> tints.busy; "done" -> tints.good; "failed" -> tints.bad; else -> tints.faint }, h.state, pulsing = h.state == "running")
                Column { Text(h.name, fontWeight = FontWeight.Medium); Text(h.activity.ifBlank { h.task }, style = MaterialTheme.typography.bodySmall, color = tints.soft, maxLines = 2, overflow = TextOverflow.Ellipsis) }
            }
        }
        if (c.work.isNotEmpty()) Text("Plan", style = MaterialTheme.typography.titleMedium, modifier = Modifier.padding(top = 6.dp))
        val depth = remember(c.work) { c.work.associate { w -> w.id to generateSequence(w) { at -> c.work.find { it.id == at.parent } }.take(6).count() - 1 } }
        c.work.forEach { w ->
            Row(Modifier.padding(start = ((depth[w.id] ?: 0) * 16).dp), horizontalArrangement = Arrangement.spacedBy(10.dp), verticalAlignment = Alignment.CenterVertically) {
                Dot(when (w.status) { "done" -> tints.good; "in_progress", "waiting" -> tints.busy; else -> tints.faint }, w.status.replace('_', ' '), pulsing = false)
                Text(w.title, modifier = Modifier.weight(1f))
                if (w.question && w.status != "done") Text("Asks you", style = MaterialTheme.typography.labelMedium, color = tints.busy, textAlign = TextAlign.End)
            }
        }
        Spacer(Modifier.height(16.dp).widthIn(min = 1.dp))
    }
}
