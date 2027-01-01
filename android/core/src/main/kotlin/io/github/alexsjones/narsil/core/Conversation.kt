package io.github.alexsjones.narsil.core

import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.contentOrNull

/** Something on the page of a session. `key` is the same for as long as it is there. */
sealed interface Item {
    val key: String

    data class You(override val key: String, val text: String, val pictures: List<String> = emptyList(), val sending: Boolean = false) : Item
    data class Reply(override val key: String, val text: String) : Item
    data class Thought(override val key: String, val text: String) : Item
    data class Tool(override val key: String, val name: String, val about: String, val input: String, val output: String?, val error: Boolean, val running: Boolean) : Item
    data class Note(override val key: String, val text: String, val bad: Boolean = false) : Item
    data class Divider(override val key: String, val text: String) : Item
}

/** How a tool call stands, as told by events: known sooner than the messages that record it. */
data class ToolRun(val name: String, val input: JsonObject, val output: String? = null, val error: Boolean = false, val running: Boolean = true)

/**
 * A session as it is shown. Nothing in it is changed: each thing that happens makes the next one.
 *
 * The page is worked out from the messages and what is known beyond them, so that it comes out the
 * same whether the messages were watched arriving, read later, or read from the end backwards.
 */
data class Conversation(
    val session: SessionRow,
    val messages: List<Message> = emptyList(),
    /** There are earlier messages that have not been read. */
    val more: Boolean = false,
    val running: Boolean = false,
    val asks: Boolean = true,
    val approvals: List<Approval> = emptyList(),
    val goal: Goal? = null,
    val work: List<WorkItem> = emptyList(),
    val helpers: List<Helper> = emptyList(),
    val context: Long = 0,
    /** The reply being written, as far as it has got. */
    val writing: String = "",
    val thinking: String = "",
    val tools: Map<String, ToolRun> = emptyMap(),
    /** What was sent from here and has not come back as a message yet. */
    val sending: List<String> = emptyList(),
    /** What was said to whoever is watching, and after which message. It is in no transcript. */
    val notices: List<Pair<Long, Item.Note>> = emptyList(),
) {
    val last: Long get() = messages.lastOrNull()?.id ?: 0
    val first: Long get() = messages.firstOrNull()?.id ?: 0

    val items: List<Item> by lazy { page() }

    private fun page(): List<Item> {
        val out = ArrayList<Item>()
        val results = HashMap<String, Block.ToolResult>()
        for (m in messages) for (b in m.blocks) if (b is Block.ToolResult) results[b.id] = b
        val shown = HashSet<String>()
        val notes = ArrayDeque(notices)
        for (m in messages) {
            when {
                m.mine && m.kind == "compaction" -> out += Item.Divider("m${m.id}", "Earlier messages summarised")
                m.mine && m.kind == "note" -> {
                    val text = m.blocks.filterIsInstance<Block.Text>().joinToString("\n") { it.text }.removePrefix("[narsil] ").trim()
                    if (text.isNotEmpty()) out += Item.Note("m${m.id}", text.lineSequence().first().take(200))
                }
                m.mine -> {
                    val text = m.blocks.filterIsInstance<Block.Text>().joinToString("\n") { it.text }
                    val pictures = m.blocks.filterIsInstance<Block.Image>().map { it.name }
                    if (text.isNotBlank() || pictures.isNotEmpty()) out += Item.You("m${m.id}", text, pictures)
                }
                else -> m.blocks.forEachIndexed { i, b ->
                    val key = "m${m.id}.$i"
                    when (b) {
                        is Block.Text -> if (b.text.isNotBlank()) out += Item.Reply(key, b.text)
                        is Block.Thinking -> if (b.text.isNotBlank()) out += Item.Thought(key, b.text)
                        is Block.ToolUse -> {
                            shown += b.id
                            out += tool(b.id, b.name, b.input, results[b.id], tools[b.id])
                        }
                        else -> {}
                    }
                }
            }
            while (notes.isNotEmpty() && notes.first().first <= m.id) out += notes.removeFirst().second
        }
        tools.forEach { (id, run) -> if (id !in shown && run.running) out += tool(id, run.name, run.input, null, run) }
        notes.forEach { out += it.second }
        if (thinking.isNotBlank()) out += Item.Thought("thinking", thinking)
        if (writing.isNotBlank()) out += Item.Reply("writing", writing)
        sending.forEachIndexed { i, text -> out += Item.You("sending$i", text, sending = true) }
        return out
    }

    private fun tool(id: String, name: String, input: JsonObject, result: Block.ToolResult?, run: ToolRun?) = Item.Tool(
        key = "t$id",
        name = name,
        about = about(name, input),
        input = spelledOut(input),
        output = result?.output ?: run?.output,
        error = result?.error ?: run?.error ?: false,
        running = result == null && run?.running == true,
    )

    /** The same after `push`. One about another session, or a subagent's own talk, changes nothing. */
    fun after(push: Push): Conversation {
        val e = push.event
        // Said of a project or a goal, not a session.
        when (e) {
            is Event.Work -> return if (e.project == session.cwd) copy(work = e.items) else this
            is Event.GoalIs -> return if (e.goal.id == session.goalId) copy(goal = e.goal) else this
            else -> {}
        }
        if (push.root != session.id) return this
        when (e) {
            is Event.Asked -> return if (approvals.any { it.id == e.approval.id }) this else copy(approvals = approvals + e.approval)
            is Event.Answered -> return copy(approvals = approvals.filter { it.id != e.id })
            is Event.HelperIs -> return copy(helpers = helpers.filter { it.id != e.helper.id } + e.helper)
            else -> {}
        }
        if (push.session != session.id) return this
        return when (e) {
            is Event.TextDelta -> copy(writing = writing + e.text)
            is Event.ThinkingDelta -> copy(thinking = thinking + e.text)
            Event.StreamReset -> copy(writing = "", thinking = "")
            is Event.Said -> with(listOf(e.message))
            is Event.ToolStart -> copy(tools = tools + (e.id to ToolRun(e.name, e.input)))
            is Event.ToolEnd -> copy(tools = tools + (e.id to (tools[e.id] ?: ToolRun("", JsonObject(emptyMap()))).copy(output = e.output, error = e.error, running = false)))
            is Event.RunState ->
                if (e.running) copy(running = true)
                else copy(running = false, writing = "", thinking = "", tools = tools.mapValues { it.value.copy(running = false) })
            is Event.Usage -> copy(context = e.context)
            is Event.Notice -> copy(notices = notices + (last to Item.Note("n${notices.size}", e.text, e.level == "error" || e.level == "warn")))
            else -> this
        }
    }

    /** With these messages too. Those it has already are not taken twice. */
    fun with(news: List<Message>): Conversation {
        val known = messages.mapTo(HashSet()) { it.id }
        val fresh = news.filter { it.id !in known }
        val said = fresh.filter { it.mine && it.kind == "message" }.flatMap { m -> m.blocks.filterIsInstance<Block.Text>().map { it.text } }
        val left = sending.toMutableList()
        said.forEach { left.remove(it) }
        // Whatever was being written is in the message now, if the agent is who said it.
        val done = news.any { !it.mine }
        val later = fresh.all { it.id > last }
        return copy(
            messages = if (later) messages + fresh else (messages + fresh).sortedBy { it.id },
            sending = left,
            writing = if (done) "" else writing,
            thinking = if (done) "" else thinking,
        )
    }

    companion object {
        /** What `session_read` answers, as a page; on top of `before`, when it was asked for what came after that. */
        fun of(read: JsonElement, before: Conversation? = null): Conversation {
            val s = read.obj("session")
            val row = SessionRow.of(s ?: JsonObject(emptyMap())).copy(running = read.flag("running"))
            val base = before?.copy(session = row, writing = "", thinking = "", sending = emptyList()) ?: Conversation(row, more = read.flag("more"))
            return base.with(read.list("messages").map(Message::of)).copy(
                running = read.flag("running"),
                asks = s.text("perm_mode") != "auto",
                approvals = read.list("approvals").map { Approval.of(it, row.id) },
                goal = read.obj("goal")?.let(Goal::of),
                work = read.list("work").map(WorkItem::of),
                helpers = read.list("agents").map(Helper::of),
                context = s.long("context_tokens"),
                tools = if (read.flag("running")) base.tools else base.tools.mapValues { it.value.copy(running = false) },
            )
        }

        /** A tool call in a few words, as narsil itself puts it. */
        fun about(name: String, input: JsonObject): String {
            fun s(k: String) = (input[k] as? JsonPrimitive)?.contentOrNull.orEmpty()
            val said = when (name) {
                "bash" -> s("command")
                "read_file", "write_file", "edit_file", "list_dir", "change_directory" -> s("path")
                "grep" -> if (s("path").isEmpty()) s("pattern") else "${s("pattern")} in ${s("path")}"
                "web_fetch" -> s("url")
                "spawn_agents" -> input.list("agents").joinToString(", ") { it.text("name") }
                "work_plan" -> input.list("items").size.let { "$it item${if (it == 1) "" else "s"}" }
                "goal_update" -> s("note")
                "goal_complete" -> s("summary")
                "goal_blocked" -> s("reason")
                else -> input.values.firstNotNullOfOrNull { (it as? JsonPrimitive)?.contentOrNull?.takeIf(String::isNotBlank) }.orEmpty()
            }
            return said.trim().lineSequence().firstOrNull().orEmpty().take(200)
        }

        private fun spelledOut(input: JsonObject): String = input.entries.joinToString("\n") { (k, v) ->
            when (v) {
                is JsonPrimitive -> v.contentOrNull.orEmpty().let { if ('\n' in it) "$k:\n$it" else "$k: $it" }
                is JsonArray, is JsonObject -> "$k: $v"
            }
        }
    }
}
