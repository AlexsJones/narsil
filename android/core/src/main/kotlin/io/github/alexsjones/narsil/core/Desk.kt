package io.github.alexsjones.narsil.core

import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.serialization.json.JsonArray

/** How many messages a session is opened with. Earlier ones are read when scrolled to. */
private const val PAGE = 60

/**
 * Everything the screens show of one computer, and everything they can do there.
 *
 * `scope` has to be on one thread: what comes from narsil and what comes from a finger are taken in turn.
 */
class Desk(private val scope: CoroutineScope, private val client: Client) {
    val connection: StateFlow<Connection> = client.state
    private val _sessions = MutableStateFlow<List<SessionRow>?>(null)
    /** Null until they have been read once. */
    val sessions: StateFlow<List<SessionRow>?> = _sessions.asStateFlow()
    private val _approvals = MutableStateFlow<List<Approval>>(emptyList())
    val approvals: StateFlow<List<Approval>> = _approvals.asStateFlow()
    private val _open = MutableStateFlow<Conversation?>(null)
    val open: StateFlow<Conversation?> = _open.asStateFlow()
    private val _trouble = MutableStateFlow<String?>(null)
    /** What last went wrong, until it is taken. */
    val trouble: StateFlow<String?> = _trouble.asStateFlow()

    /** The session that is wanted on screen: it may not have been read yet. */
    private var wanted: String? = null
    /** What was pushed about it meanwhile. */
    private val early = ArrayList<Push>()
    private var listing: Job? = null
    private var running: Job? = null

    init {
        scope.launch { client.pushes.collect(::happened) }
        scope.launch {
            client.state.collect { if (it is Connection.Online) cameOnline() }
        }
    }

    fun start() {
        if (running?.isActive == true) client.hurry() else running = scope.launch { client.run() }
    }

    fun stop() {
        running?.cancel()
        running = null
    }

    fun tookTrouble() { _trouble.value = null }

    private fun attempt(what: suspend () -> Unit) = scope.launch {
        try {
            what()
        } catch (e: NarsilException) {
            _trouble.value = e.message
        }
    }

    private fun cameOnline() {
        attempt { list() }
        wanted?.let { id -> attempt { read(id) } }
    }

    private suspend fun list() {
        _sessions.value = (client.call("session_list") as? JsonArray).orEmpty().map(SessionRow::of)
        _approvals.value = (client.call("approvals") as? JsonArray).orEmpty().map { Approval.of(it) }
    }

    fun refresh() = attempt { list() }

    /** The list, a moment from now: what changes it comes in bursts. */
    private fun listSoon() {
        if (listing?.isActive == true) return
        listing = scope.launch {
            delay(400)
            runCatching { list() }
        }
    }

    private fun happened(push: Push) {
        when (val e = push.event) {
            is Event.Asked -> {
                val title = _sessions.value?.find { it.id == push.root }?.title.orEmpty()
                _approvals.update { all -> if (all.any { it.id == e.approval.id }) all else all + e.approval.copy(title = title) }
                listSoon()
            }
            is Event.Answered -> {
                _approvals.update { all -> all.filter { it.id != e.id } }
                listSoon()
            }
            is Event.RunState, Event.SessionChanged, is Event.GoalIs -> listSoon()
            else -> {}
        }
        val shown = _open.value
        if (shown == null) {
            if (wanted != null) early += push
            return
        }
        _open.value = shown.after(push)
        if (push.event == Event.SessionChanged && push.root == shown.session.id) attempt { read(shown.session.id) }
    }

    /** Put a session on screen. */
    fun open(id: String) {
        if (wanted == id && _open.value != null) return
        wanted = id
        _open.value = null
        early.clear()
        attempt { read(id) }
    }

    fun close() {
        wanted = null
        _open.value = null
        early.clear()
    }

    /** Be told of what happens in a session, then read what has: in that order nothing falls between. */
    private suspend fun read(id: String) {
        client.call("attach", "id" to id)
        val had = _open.value?.takeIf { it.session.id == id && it.messages.isNotEmpty() }
        val answer = if (had == null) client.call("session_read", "id" to id, "limit" to PAGE) else client.call("session_read", "id" to id, "after" to had.last)
        if (wanted != id) return
        // What was watched arriving meanwhile is there already, and is not taken twice.
        var now = Conversation.of(answer, _open.value?.takeIf { it.session.id == id && had != null })
        early.forEach { now = now.after(it) }
        early.clear()
        _open.value = now
    }

    private var readingEarlier = false

    fun earlier() {
        val shown = _open.value ?: return
        if (!shown.more || readingEarlier) return
        readingEarlier = true
        attempt {
            try {
                val answer = client.call("session_read", "id" to shown.session.id, "before" to shown.first, "limit" to PAGE)
                _open.update { now -> if (now?.session?.id != shown.session.id) now else now.with(answer.list("messages").map(Message::of)).copy(more = answer.flag("more")) }
            } finally {
                readingEarlier = false
            }
        }
    }

    /** Send a message to the session on screen. False, and nothing is sent, when there is no connection. */
    fun send(text: String, pictures: List<Picture> = emptyList()): Boolean {
        val id = _open.value?.session?.id ?: return false
        if (client.state.value !is Connection.Online) {
            _trouble.value = "Not connected to the computer"
            return false
        }
        if (text.isNotBlank()) _open.update { it?.copy(sending = it.sending + text) }
        attempt {
            try {
                say(id, text, pictures)
            } catch (e: NarsilException) {
                _open.update { now -> if (now?.session?.id != id) now else now.copy(sending = now.sending - text) }
                throw e
            }
        }
        return true
    }

    private suspend fun say(id: String, text: String, pictures: List<Picture>) {
        val sent = JsonArray(pictures.map { fields("name" to it.name, "data" to it.data) })
        client.call("send", "session" to id, "text" to text, "pictures" to sent, patience = 120_000)
    }

    /** Begin a session in `cwd` by saying something in it, or as a goal it works on until it is done. */
    suspend fun begin(cwd: String, text: String, goal: Boolean): String {
        if (goal) return client.call("goal_add", "objective" to text, "cwd" to cwd).obj("session").text("id")
        val id = client.call("session_create", "cwd" to cwd).obj("session").text("id")
        say(id, text, emptyList())
        return id
    }

    fun interrupt() = onOpen { client.call("interrupt", "session" to it) }
    fun resume() = onOpen { client.call("resume", "session" to it) }

    /**
     * Ask again for a prompt already said. No second bubble is put up here: the computer either
     * starts the one still waiting, pictures included, or appends the message itself.
     */
    fun resend(text: String) = onOpen { client.call("resend", "session" to it, "text" to text) }
    fun compact() = onOpen { client.call("compact", "session" to it, patience = 300_000) }
    fun askFirst() = onOpen { client.call("set_mode", "session" to it, "mode" to "ask"); read(it) }
    fun setModel(model: String) = onOpen { client.call("set_model", "session" to it, "model" to model); read(it) }
    fun goal(action: String) = attempt { _open.value?.goal?.let { client.call("goal_action", "id" to it.id, "action" to action) } }

    private fun onOpen(what: suspend (String) -> Unit) = attempt { _open.value?.session?.id?.let { what(it) } }

    fun answer(approval: Approval, yes: Boolean) = attempt {
        client.call("approve", "id" to approval.id, "decision" to if (yes) "allow" else "deny")
    }

    fun rename(id: String, title: String) = attempt { client.call("session_rename", "id" to id, "title" to title); list() }

    fun delete(id: String) = attempt {
        client.call("session_delete", "id" to id)
        if (wanted == id) close()
        list()
    }

    suspend fun models(): List<ModelChoice> = client.call("models", patience = 60_000).list("providers").map { p ->
        ModelChoice(p.text("name"), p.list("models").mapNotNull { (it as? kotlinx.serialization.json.JsonPrimitive)?.content }, p.text("error"))
    }

    suspend fun search(query: String): List<SessionRow> =
        (client.call("session_search", "query" to query) as? JsonArray).orEmpty().mapNotNull { it.obj("session")?.let(SessionRow::of) }
}
