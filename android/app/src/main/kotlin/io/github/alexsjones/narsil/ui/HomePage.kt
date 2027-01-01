package io.github.alexsjones.narsil.ui

import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.ExtendedFloatingActionButton
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import io.github.alexsjones.narsil.NarsilApp
import io.github.alexsjones.narsil.R
import io.github.alexsjones.narsil.core.Connection
import io.github.alexsjones.narsil.core.Desk
import io.github.alexsjones.narsil.core.NarsilException
import io.github.alexsjones.narsil.core.SessionRow
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

/** Show what went wrong, once, at the foot of the page. */
@Composable
fun Troubles(desk: Desk, snack: SnackbarHostState) {
    val trouble by desk.trouble.collectAsStateWithLifecycle()
    LaunchedEffect(trouble) {
        trouble?.let { said ->
            desk.tookTrouble()
            snack.showSnackbar(said.replaceFirstChar(Char::uppercase))
        }
    }
}

/** How the line is, when it is not as it should be. */
@Composable
fun ConnectionLine(connection: Connection, onRetry: () -> Unit) {
    val (text, color) = when (connection) {
        is Connection.Waiting -> connection.why to tints.bad
        is Connection.Refused -> (if (connection.why == "unpaired") "This phone is no longer paired with the computer" else connection.error) to tints.bad
        else -> return
    }
    Row(Modifier.fillMaxWidth().padding(start = 16.dp, end = 8.dp), verticalAlignment = Alignment.CenterVertically) {
        Dot(color, "Not connected")
        Text(text, style = MaterialTheme.typography.bodySmall, color = tints.soft, modifier = Modifier.weight(1f).padding(horizontal = 10.dp, vertical = 8.dp))
        if (connection is Connection.Waiting) TextButton(onRetry) { Text("Try now") }
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun HomePage(at: NarsilApp.At, onOpen: (String) -> Unit, onUnpair: () -> Unit) {
    val desk = at.desk
    val connection by desk.connection.collectAsStateWithLifecycle()
    val sessions by desk.sessions.collectAsStateWithLifecycle()
    val approvals by desk.approvals.collectAsStateWithLifecycle()
    val snack = remember { SnackbarHostState() }
    var menu by remember { mutableStateOf(false) }
    var leaving by remember { mutableStateOf(false) }
    var beginning by rememberSaveable { mutableStateOf(false) }
    var searching by rememberSaveable { mutableStateOf(false) }
    var query by rememberSaveable { mutableStateOf("") }
    var found by remember { mutableStateOf<List<SessionRow>?>(null) }
    val online = connection is Connection.Online
    Troubles(desk, snack)
    LaunchedEffect(query, searching) {
        found = null
        if (!searching || query.isBlank()) return@LaunchedEffect
        delay(300)
        found = runCatching { desk.search(query.trim()) }.getOrNull()
    }

    Scaffold(
        topBar = {
            Column {
                TopAppBar(
                    title = {
                        if (searching) {
                            OutlinedTextField(query, { query = it }, Modifier.fillMaxWidth().padding(end = 8.dp), placeholder = { Text("Search sessions") }, singleLine = true)
                        } else {
                            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                                Text(at.paired.computer, maxLines = 1, overflow = TextOverflow.Ellipsis)
                                when (connection) {
                                    is Connection.Online -> Dot(tints.good, "Connected")
                                    Connection.Connecting -> Dot(tints.busy, "Connecting", pulsing = true)
                                    else -> {}
                                }
                            }
                        }
                    },
                    actions = {
                        Act(if (searching) R.drawable.ic_close else R.drawable.ic_search, if (searching) "Stop searching" else "Search") { searching = !searching; query = "" }
                        Box {
                            Act(R.drawable.ic_more, "More") { menu = true }
                            DropdownMenu(menu, { menu = false }) {
                                DropdownMenuItem({ Text("Forget this computer") }, { menu = false; leaving = true })
                            }
                        }
                    },
                )
                ConnectionLine(connection) { desk.start() }
            }
        },
        floatingActionButton = {
            if (online) ExtendedFloatingActionButton({ beginning = true }, containerColor = MaterialTheme.colorScheme.primary, contentColor = MaterialTheme.colorScheme.onPrimary) {
                Icon(painterResource(R.drawable.ic_add), null, Modifier.size(20.dp))
                Text("New session", Modifier.padding(start = 8.dp))
            }
        },
        snackbarHost = { SnackbarHost(snack) },
    ) { inside ->
        val shown = if (searching && query.isNotBlank()) found.orEmpty() else sessions
        LazyColumn(Modifier.fillMaxSize().padding(inside), contentPadding = PaddingValues(bottom = 96.dp)) {
            if (!searching) items(approvals, key = { "a" + it.id }) { a ->
                ApprovalCard(a, a.title.ifBlank { null }, { desk.answer(a, it) }, Modifier.padding(horizontal = 12.dp, vertical = 5.dp).animateItem(), onOpen = { onOpen(a.root) })
            }
            when {
                shown == null -> item { if (connection is Connection.Connecting || online) Box(Modifier.fillMaxWidth().padding(top = 80.dp), Alignment.Center) { CircularProgressIndicator(Modifier.size(28.dp), strokeWidth = 3.dp) } }
                shown.isEmpty() -> item {
                    Text(
                        when { searching && found == null -> "" ; searching -> "No session says that"; else -> "No sessions yet. Start one here and it is on your computer too." },
                        color = tints.soft, textAlign = TextAlign.Center, modifier = Modifier.fillMaxWidth().padding(40.dp),
                    )
                }
                else -> items(shown, key = { it.id }) { s -> SessionLine(s, desk, online, onOpen = { onOpen(s.id) }, Modifier.animateItem()) }
            }
        }
    }
    if (leaving) AlertDialog(
        { leaving = false },
        confirmButton = { TextButton({ leaving = false; onUnpair() }) { Text("Forget", color = tints.bad) } },
        dismissButton = { TextButton({ leaving = false }) { Text("Keep") } },
        title = { Text("Forget ${at.paired.computer}?") },
        text = { Text("You will need a new code to connect again. To shut this phone out for good, also run narsil phone forget on the computer.") },
    )
    if (beginning) BeginSheet(desk, sessions.orEmpty(), { beginning = false }) { beginning = false; onOpen(it) }
}

@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun SessionLine(s: SessionRow, desk: Desk, online: Boolean, onOpen: () -> Unit, modifier: Modifier) {
    var menu by remember { mutableStateOf(false) }
    var renaming by remember { mutableStateOf(false) }
    var deleting by remember { mutableStateOf(false) }
    Box(modifier) {
        Row(
            Modifier.fillMaxWidth().combinedClickable(onLongClickLabel = "More", onLongClick = { if (online) menu = true }, onClick = onOpen).padding(horizontal = 16.dp, vertical = 12.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Column(Modifier.weight(1f)) {
                Text(s.name, maxLines = 1, overflow = TextOverflow.Ellipsis, fontWeight = FontWeight.Medium)
                Text(listOfNotNull(s.folder, "goal".takeIf { s.goalId != null }, s.model.substringAfter('/')).joinToString(" · "), maxLines = 1, overflow = TextOverflow.Ellipsis, style = MaterialTheme.typography.bodySmall, color = tints.soft)
            }
            when {
                s.asking > 0 -> Text("Needs you", style = MaterialTheme.typography.labelMedium, color = tints.busy, modifier = Modifier.padding(start = 12.dp))
                s.running -> Dot(tints.busy, "Working", pulsing = true, modifier = Modifier.padding(start = 12.dp))
                else -> Text(ago(s.updatedAt), style = MaterialTheme.typography.labelMedium, color = tints.faint, modifier = Modifier.padding(start = 12.dp))
            }
        }
        DropdownMenu(menu, { menu = false }) {
            DropdownMenuItem({ Text("Rename") }, { menu = false; renaming = true })
            DropdownMenuItem({ Text("Delete", color = tints.bad) }, { menu = false; deleting = true })
        }
    }
    if (renaming) RenameDialog(s.title, { renaming = false }) { renaming = false; desk.rename(s.id, it) }
    if (deleting) DeleteDialog(s.name, { deleting = false }) { deleting = false; desk.delete(s.id) }
}

@Composable
fun RenameDialog(title: String, onDismiss: () -> Unit, onRename: (String) -> Unit) {
    var name by rememberSaveable { mutableStateOf(title) }
    AlertDialog(
        onDismiss,
        confirmButton = { TextButton({ onRename(name.trim()) }, enabled = name.isNotBlank()) { Text("Rename") } },
        dismissButton = { TextButton(onDismiss) { Text("Cancel") } },
        title = { Text("Rename session") },
        text = { OutlinedTextField(name, { name = it }, singleLine = true) },
    )
}

@Composable
fun DeleteDialog(name: String, onDismiss: () -> Unit, onDelete: () -> Unit) = AlertDialog(
    onDismiss,
    confirmButton = { TextButton(onDelete) { Text("Delete", color = tints.bad) } },
    dismissButton = { TextButton(onDismiss) { Text("Keep it") } },
    title = { Text("Delete “$name”?") },
    text = { Text("It is deleted from your computer, for good. Files it changed stay as they are.") },
)

/** A new session: what to do, and where. The places are those that sessions have been in. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun BeginSheet(desk: Desk, sessions: List<SessionRow>, onDismiss: () -> Unit, onBegun: (String) -> Unit) {
    val places = remember(sessions) { sessions.map { it.cwd }.distinct() }
    var text by rememberSaveable { mutableStateOf("") }
    var cwd by rememberSaveable { mutableStateOf(places.firstOrNull().orEmpty()) }
    var goal by rememberSaveable { mutableStateOf(false) }
    var choosing by remember { mutableStateOf(false) }
    var busy by remember { mutableStateOf(false) }
    var wrong by remember { mutableStateOf<String?>(null) }
    val scope = rememberCoroutineScope()
    ModalBottomSheet(onDismiss, sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)) {
        Column(Modifier.padding(horizontal = 20.dp).navigationBarsPadding().imePadding(), verticalArrangement = Arrangement.spacedBy(14.dp)) {
            Text("New session", style = MaterialTheme.typography.titleLarge)
            OutlinedTextField(text, { text = it; wrong = null }, Modifier.fillMaxWidth(), label = { Text(if (goal) "What should it achieve?" else "What should it do?") }, minLines = 3, maxLines = 8)
            Box {
                OutlinedTextField(
                    cwd, { cwd = it; wrong = null }, Modifier.fillMaxWidth(), label = { Text("Folder on the computer") }, singleLine = true, textStyle = code,
                    trailingIcon = if (places.size > 1) ({ Act(R.drawable.ic_down, "Recent folders") { choosing = true } }) else null,
                )
                DropdownMenu(choosing, { choosing = false }) { places.take(12).forEach { p -> DropdownMenuItem({ Text(p, style = code) }, { cwd = p; choosing = false }) } }
            }
            HorizontalDivider()
            Row(verticalAlignment = Alignment.CenterVertically) {
                Column(Modifier.weight(1f)) {
                    Text("Keep going until it is done")
                    Text("Works as a goal, unattended and without asking first", style = MaterialTheme.typography.bodySmall, color = tints.soft)
                }
                Switch(goal, { goal = it })
            }
            wrong?.let { Text(it.replaceFirstChar(Char::uppercase), color = tints.bad) }
            Button({
                busy = true
                scope.launch {
                    try {
                        onBegun(desk.begin(cwd.trim(), text.trim(), goal))
                    } catch (e: NarsilException) {
                        wrong = e.message
                        busy = false
                    }
                }
            }, Modifier.fillMaxWidth(), enabled = !busy && text.isNotBlank() && cwd.isNotBlank()) { Text(if (busy) "Starting…" else "Start") }
            Spacer(Modifier.height(8.dp))
        }
    }
}
