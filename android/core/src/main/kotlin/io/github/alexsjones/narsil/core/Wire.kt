package io.github.alexsjones.narsil.core

import java.net.URI
import java.net.URLDecoder
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.booleanOrNull
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.longOrNull

/*
 * What narsil says, read into what the app uses. docs/phone.md has the protocol.
 *
 * It is read by hand and leniently: a narsil that is newer than the app says things the app
 * does not know, and those are passed over, not failed on.
 */

const val PROTOCOL = 1

fun JsonElement?.obj(key: String): JsonObject? = (this as? JsonObject)?.get(key) as? JsonObject
fun JsonElement?.list(key: String): List<JsonElement> = ((this as? JsonObject)?.get(key) as? JsonArray).orEmpty()
fun JsonElement?.textOrNull(key: String): String? = ((this as? JsonObject)?.get(key) as? JsonPrimitive)?.contentOrNull
fun JsonElement?.text(key: String): String = textOrNull(key).orEmpty()
fun JsonElement?.long(key: String): Long = ((this as? JsonObject)?.get(key) as? JsonPrimitive)?.longOrNull ?: 0
fun JsonElement?.flag(key: String): Boolean = ((this as? JsonObject)?.get(key) as? JsonPrimitive)?.booleanOrNull ?: false

/** What the QR code says: where narsil is, and the code to be paired by. */
data class PairingLink(val host: String, val port: Int, val code: String) {
    companion object {
        private val HOST = Regex("[A-Za-z0-9]([A-Za-z0-9.-]*[A-Za-z0-9])?")

        /** Null when it is not one: a QR code can hold anything. */
        fun parse(text: String): PairingLink? {
            val uri = runCatching { URI(text.trim()) }.getOrNull() ?: return null
            if (uri.scheme != "narsil" || uri.host != "pair") return null
            val given = uri.rawQuery.orEmpty().split('&').mapNotNull { part ->
                val at = part.indexOf('=')
                if (at < 0) null else part.take(at) to runCatching { URLDecoder.decode(part.drop(at + 1), "UTF-8") }.getOrDefault("")
            }.toMap()
            val host = given["host"].orEmpty()
            val port = given["port"]?.toIntOrNull() ?: return null
            val code = given["code"].orEmpty()
            if (!HOST.matches(host) || port !in 1..65535 || code.isEmpty()) return null
            return PairingLink(host, port, code)
        }
    }
}

/** A computer this phone is paired with. The token opens its door: it is kept encrypted. */
data class Paired(val host: String, val port: Int, val token: String, val computer: String) {
    // Not in a log, whatever prints it.
    override fun toString() = "Paired($computer at $host:$port)"
}

data class SessionRow(
    val id: String,
    val title: String,
    val cwd: String,
    val goalId: String?,
    val model: String,
    val running: Boolean,
    val asking: Int,
    val updatedAt: Long,
) {
    val name get() = title.ifBlank { "New session" }
    val folder get() = cwd.trimEnd('/').substringAfterLast('/').ifEmpty { cwd }

    companion object {
        fun of(v: JsonElement) = SessionRow(
            id = v.text("id"), title = v.text("title"), cwd = v.text("cwd"), goalId = v.textOrNull("goal_id"), model = v.text("model"),
            // (A whole session, as a search gives, says it in other words.)
            running = v.flag("running") || v.text("run_state") == "running",
            asking = v.long("asking").toInt(), updatedAt = v.long("updated_at"),
        )
    }
}

/** Something the agent waits for a yes or a no to. `root` is the session to open to see it in. */
data class Approval(val id: String, val root: String, val tool: String, val summary: String, val title: String, val agent: String?, val askedBy: String?) {
    companion object {
        fun of(v: JsonElement, root: String = v.text("root")) =
            Approval(v.text("id"), root, v.text("tool"), v.text("summary"), v.text("title"), v.textOrNull("agent"), v.textOrNull("asked_by"))
    }
}

data class Goal(val id: String, val objective: String, val status: String, val note: String) {
    val open get() = status != "completed" && status != "cancelled"

    companion object {
        fun of(v: JsonElement) = Goal(v.text("id"), v.text("objective"), v.text("status"), v.text("note"))
    }
}

data class WorkItem(val id: String, val title: String, val status: String, val parent: String?, val question: Boolean) {
    companion object {
        fun of(v: JsonElement) = WorkItem(v.text("id"), v.text("title"), v.text("status"), v.textOrNull("parent"), v.text("kind") == "question")
    }
}

data class Helper(val id: String, val name: String, val task: String, val state: String, val activity: String) {
    companion object {
        fun of(v: JsonElement) = Helper(v.text("id"), v.text("name"), v.text("task"), v.text("state"), v.text("activity"))
    }
}

data class ModelChoice(val provider: String, val models: List<String>, val error: String)

/** A photograph to go with a message: its name, and the file in base64. */
data class Picture(val name: String, val data: String) {
    override fun toString() = "Picture($name)"
}

sealed interface Block {
    data class Text(val text: String) : Block
    data class Thinking(val text: String) : Block
    data class ToolUse(val id: String, val name: String, val input: JsonObject) : Block
    data class ToolResult(val id: String, val output: String, val error: Boolean) : Block
    data class Image(val name: String) : Block

    companion object {
        fun of(v: JsonElement): Block? = when (v.text("type")) {
            "text" -> Text(v.text("text"))
            "thinking" -> Thinking(v.text("text"))
            "tool_use" -> ToolUse(v.text("id"), v.text("name"), v.obj("input") ?: JsonObject(emptyMap()))
            "tool_result" -> ToolResult(v.text("tool_use_id"), v.text("content"), v.flag("is_error"))
            "image" -> Image(v.text("name"))
            else -> null
        }
    }
}

data class Message(val id: Long, val mine: Boolean, val kind: String, val blocks: List<Block>) {
    companion object {
        fun of(v: JsonElement) = Message(v.long("id"), v.text("role") == "user", v.text("kind"), v.list("blocks").mapNotNull(Block::of))
    }
}

sealed interface Event {
    data class TextDelta(val text: String) : Event
    data class ThinkingDelta(val text: String) : Event
    data object StreamReset : Event
    data class Said(val message: Message) : Event
    data class ToolStart(val id: String, val name: String, val input: JsonObject) : Event
    data class ToolEnd(val id: String, val output: String, val error: Boolean) : Event
    data class RunState(val running: Boolean) : Event
    data class Usage(val context: Long) : Event
    data class Asked(val approval: Approval) : Event
    data class Answered(val id: String) : Event
    data class Notice(val level: String, val text: String) : Event
    data class GoalIs(val goal: Goal) : Event
    data class Work(val project: String, val items: List<WorkItem>) : Event
    data class HelperIs(val helper: Helper) : Event
    data object SessionChanged : Event

    companion object {
        /** Null for one this app does not know. */
        fun of(v: JsonElement?, root: String, agent: String?): Event? = when (v.text("type")) {
            "text_delta" -> TextDelta(v.text("text"))
            "thinking_delta" -> ThinkingDelta(v.text("text"))
            "stream_reset" -> StreamReset
            "message" -> v.obj("msg")?.let { Said(Message.of(it)) }
            "tool_start" -> ToolStart(v.text("id"), v.text("name"), v.obj("input") ?: JsonObject(emptyMap()))
            "tool_end" -> ToolEnd(v.text("id"), v.text("output"), v.flag("is_error"))
            "run_state" -> RunState(v.text("state") == "running")
            "usage" -> Usage(v.long("context_tokens"))
            "approval" -> v?.let { Asked(Approval.of(it, root).copy(agent = agent)) }
            "approval_done" -> Answered(v.text("id"))
            "notice" -> Notice(v.text("level"), v.text("text"))
            "goal" -> v.obj("goal")?.let { GoalIs(Goal.of(it)) }
            "work" -> Work(v.text("project"), v.list("items").map(WorkItem::of))
            "agent" -> v.obj("info")?.let { HelperIs(Helper.of(it)) }
            "session_changed" -> SessionChanged
            else -> null
        }
    }
}

/** Something that happened, and where: `root` is the session, `session` it or a subagent of it. */
data class Push(val root: String, val session: String, val event: Event) {
    companion object {
        fun of(v: JsonObject): Push? {
            val root = v.text("root")
            return Event.of(v["event"], root, v.textOrNull("agent"))?.let { Push(root, v.text("session"), it) }
        }
    }
}

/** A JSON object of the fields that were given. */
fun fields(vararg pairs: Pair<String, Any?>): JsonObject = JsonObject(
    pairs.filter { it.second != null }.associate { (k, v) ->
        k to when (v) {
            is JsonElement -> v
            is String -> JsonPrimitive(v)
            is Number -> JsonPrimitive(v)
            is Boolean -> JsonPrimitive(v)
            else -> JsonNull
        }
    },
)
