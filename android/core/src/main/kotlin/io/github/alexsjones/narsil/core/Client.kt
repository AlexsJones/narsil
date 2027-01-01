package io.github.alexsjones.narsil.core

import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.atomic.AtomicLong
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.TimeoutCancellationException
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.receiveAsFlow
import kotlinx.coroutines.withTimeout
import kotlinx.coroutines.withTimeoutOrNull
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive

/** An open WebSocket. */
interface Wire {
    fun send(text: String): Boolean
    fun close()
}

/** What comes of a WebSocket. `closed` is called once, last, whether or not it ever opened. */
interface Listener {
    fun opened()
    fun said(text: String)
    fun closed(why: String)
}

/** How a WebSocket is opened: by the phone's network stack, or a test's. */
fun interface Dialer {
    fun dial(host: String, port: Int, listener: Listener): Wire
}

/** narsil said no, or could not be asked. The message is for the user. */
class NarsilException(message: String) : Exception(message)

/** narsil will not have this phone. `why` is its word for it: unpaired, code, protocol. */
class RefusedException(val why: String, message: String) : Exception(message)

sealed interface Connection {
    data object Off : Connection
    data object Connecting : Connection
    data class Online(val computer: String, val version: String) : Connection
    /** Not connected, and trying again shortly. */
    data class Waiting(val why: String) : Connection
    /** Not connected, and trying again would not help. */
    data class Refused(val why: String, val error: String) : Connection
}

private sealed interface Heard {
    data object Opened : Heard
    data class Text(val text: String) : Heard
    data class Closed(val why: String) : Heard
}

/** The WebSocket's callbacks as something to wait on. */
private class Line(dialer: Dialer, host: String, port: Int) {
    val heard = Channel<Heard>(Channel.UNLIMITED)
    val wire = dialer.dial(host, port, object : Listener {
        override fun opened() { heard.trySend(Heard.Opened) }
        override fun said(text: String) { heard.trySend(Heard.Text(text)) }
        override fun closed(why: String) { heard.trySend(Heard.Closed(why)) }
    })

    /** Say who this is. What narsil says of itself, if it will have us. */
    suspend fun greet(hello: JsonObject): JsonObject = try {
        withTimeout(20_000) {
            while (true) {
                when (val h = heard.receive()) {
                    Heard.Opened -> wire.send(hello.toString())
                    is Heard.Closed -> throw NarsilException(h.why)
                    is Heard.Text -> {
                        val v = runCatching { Json.parseToJsonElement(h.text) as JsonObject }.getOrNull() ?: throw NarsilException("what answered is not narsil")
                        if (v.flag("ok")) return@withTimeout v
                        val why = v.text("why")
                        // Trouble on its side passes; the rest do not.
                        if (why.isEmpty() || why == "trouble") throw NarsilException(v.text("error").ifEmpty { "narsil did not answer as expected" })
                        throw RefusedException(why, v.text("error"))
                    }
                }
            }
            @Suppress("UNREACHABLE_CODE") error("unreachable")
        }
    } catch (e: TimeoutCancellationException) {
        throw NarsilException("the computer did not answer")
    }
}

/** Be paired with the computer a QR code names. */
suspend fun pair(dialer: Dialer, link: PairingLink, name: String): Paired {
    val line = Line(dialer, link.host, link.port)
    try {
        val yes = line.greet(fields("protocol" to PROTOCOL, "code" to link.code, "name" to name))
        val token = yes.textOrNull("token") ?: throw NarsilException("narsil gave no token")
        return Paired(link.host, link.port, token, yes.text("computer").ifEmpty { link.host })
    } finally {
        line.wire.close()
    }
}

/** The conversation with one computer's narsil, kept up for as long as [run] runs. */
class Client(private val dialer: Dialer, val paired: Paired) {
    private val connection = MutableStateFlow<Connection>(Connection.Off)
    val state: StateFlow<Connection> = connection.asStateFlow()

    private val pushed = Channel<Push>(Channel.UNLIMITED)
    /** What happens, in the order it happened. For one reader. */
    val pushes: Flow<Push> = pushed.receiveAsFlow()

    private val waiting = ConcurrentHashMap<Long, CompletableDeferred<JsonElement>>()
    private val next = AtomicLong(1)
    private val hurry = Channel<Unit>(Channel.CONFLATED)
    @Volatile private var wire: Wire? = null

    /** Try now, and not when the wait is over. */
    fun hurry() { hurry.trySend(Unit) }

    /** Connect, and again whenever it is lost, until cancelled or refused. */
    suspend fun run() {
        var failures = 0
        try {
            while (true) {
                connection.value = Connection.Connecting
                var online = false
                val why = try {
                    once { online = true }
                } catch (e: NarsilException) {
                    e.message.orEmpty()
                } catch (e: RefusedException) {
                    connection.value = Connection.Refused(e.why, e.message.orEmpty())
                    return
                }
                failures = if (online) 0 else failures + 1
                connection.value = Connection.Waiting(why)
                withTimeoutOrNull(minOf(1000L shl minOf(failures, 5), 20_000L)) { hurry.receive() }
            }
        } finally {
            if (connection.value !is Connection.Refused) connection.value = Connection.Off
        }
    }

    /** One connection, from greeting to end. Why it ended. */
    private suspend fun once(opened: () -> Unit): String {
        val line = Line(dialer, paired.host, paired.port)
        try {
            val yes = line.greet(fields("protocol" to PROTOCOL, "token" to paired.token))
            wire = line.wire
            opened()
            connection.value = Connection.Online(yes.text("computer"), yes.text("version"))
            while (true) {
                when (val h = line.heard.receive()) {
                    Heard.Opened -> {}
                    is Heard.Closed -> return h.why
                    is Heard.Text -> take(h.text)
                }
            }
        } finally {
            wire = null
            line.wire.close()
            val lost = NarsilException("the connection was lost")
            waiting.keys.toList().forEach { waiting.remove(it)?.completeExceptionally(lost) }
        }
    }

    private fun take(text: String) {
        val v = runCatching { Json.parseToJsonElement(text) as JsonObject }.getOrNull() ?: return
        v.obj("push")?.let { Push.of(it) }?.let { pushed.trySend(it) }
        val reply = v.obj("reply") ?: return
        val asked = waiting.remove(reply.long("id")) ?: return
        if (reply.flag("ok")) asked.complete(reply["data"] ?: JsonNull)
        else asked.completeExceptionally(NarsilException(reply.text("error").ifEmpty { "narsil said no" }))
    }

    /** Ask for something, and wait for the answer. */
    suspend fun call(op: String, vararg with: Pair<String, Any?>, patience: Long = 30_000): JsonElement {
        val open = wire ?: throw NarsilException("not connected to the computer")
        val id = next.getAndIncrement()
        val answer = CompletableDeferred<JsonElement>()
        waiting[id] = answer
        try {
            val cmd = JsonObject(mapOf("op" to JsonPrimitive(op)) + fields(*with))
            if (!open.send(JsonObject(mapOf("id" to JsonPrimitive(id), "cmd" to cmd)).toString())) throw NarsilException("the connection was lost")
            // It may have gone between being looked at and being used, after its end was told of.
            if (wire !== open && !answer.isCompleted) throw NarsilException("the connection was lost")
            return withTimeout(patience) { answer.await() }
        } catch (e: TimeoutCancellationException) {
            throw NarsilException("the computer took too long to answer")
        } catch (e: CancellationException) {
            throw e
        } finally {
            waiting.remove(id)
        }
    }
}
