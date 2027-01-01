package io.github.alexsjones.narsil.core

import java.net.ServerSocket
import java.net.URI
import java.net.http.HttpClient
import java.net.http.WebSocket
import java.nio.file.Files
import java.nio.file.Path
import java.util.concurrent.CompletionStage
import java.util.concurrent.Executors
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.asCoroutineDispatcher
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeout
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.Before
import org.junit.Test

/** The JDK's WebSocket, to a narsil on this machine. */
private val jdk = Dialer { host, port, listener ->
    val gone = java.util.concurrent.atomic.AtomicBoolean()
    fun closed(why: String) { if (gone.compareAndSet(false, true)) listener.closed(why) }
    val socket = HttpClient.newHttpClient().newWebSocketBuilder().buildAsync(URI("ws://$host:$port/"), object : WebSocket.Listener {
        val text = StringBuilder()
        override fun onOpen(ws: WebSocket) { listener.opened(); ws.request(1) }
        override fun onText(ws: WebSocket, data: CharSequence, last: Boolean): CompletionStage<*>? {
            text.append(data)
            if (last) { listener.said(text.toString()); text.clear() }
            ws.request(1)
            return null
        }
        override fun onClose(ws: WebSocket, code: Int, reason: String): CompletionStage<*>? { closed("closed"); return null }
        override fun onError(ws: WebSocket, e: Throwable) = closed(e.toString())
    })
    socket.exceptionally { closed(it.toString()); null }
    object : Wire {
        override fun send(text: String) = runCatching { socket.join().sendText(text, true).join() }.isSuccess
        override fun close() { socket.thenAccept { it.abort() }; closed("closed here") }
    }
}

/** The app's side against the real thing: a daemon of its own, with narsil's scripted model. NARSIL_BIN names the program. */
class LiveTest {
    private val bin = System.getenv("NARSIL_BIN").orEmpty()
    private val base: Path = Files.createTempDirectory("nrs")
    private val port = ServerSocket(0).use { it.localPort }
    private val thread = Executors.newSingleThreadExecutor().asCoroutineDispatcher()
    private val scope = CoroutineScope(thread + SupervisorJob())
    private val work = Files.createDirectories(base.resolve("work")).toRealPath()

    private fun narsil(vararg args: String): String {
        val p = ProcessBuilder(bin, *args).directory(work.toFile()).redirectErrorStream(true)
        p.environment().apply { put("NARSIL_HOME", "$base/n"); put("NARSIL_RUNTIME_DIR", "$base/r"); put("HOME", "$base") }
        val run = p.start()
        return run.inputStream.bufferedReader().readText().also { assertEquals(it, 0, run.waitFor()) }
    }

    @Before fun begin() {
        assumeTrue("NARSIL_BIN is not set", bin.isNotEmpty())
        narsil("setup", "--yes", "--provider", "mock", "--no-test")
        val config = base.resolve("n/config/config.toml")
        Files.writeString(config, Files.readString(config).replace("port = 4517", "port = $port"))
        narsil("phone", "on", "--no-serve")
    }

    @After fun end() {
        scope.cancel()
        if (bin.isNotEmpty()) narsil("stop")
        base.toFile().deleteRecursively()
    }

    private suspend fun <T> Flow<T>.until(what: (T) -> Boolean): T = withTimeout(20_000) { first(what) }

    private suspend fun paired(): Paired {
        val link = narsil("phone", "pair", "--host", "127.0.0.1").split(Regex("\\s+")).firstNotNullOf(PairingLink::parse)
        return pair(jdk, link, "Test phone")
    }

    @Test fun `a phone does what the window on the computer does`() = runBlocking {
        val client = Client(jdk, paired())
        val desk = Desk(scope, client)
        withContext(thread) { desk.start() }
        assertEquals(emptyList<SessionRow>(), desk.sessions.until { it != null })

        // Begin a session, and watch it ask.
        val id = withContext(thread) { desk.begin("$work", "!bash echo made > made.txt ;; !say All done", false) }
        withContext(thread) { desk.open(id) }
        val asked = desk.open.until { it?.approvals?.isNotEmpty() == true }!!
        assertEquals("bash", asked.approvals.single().tool)
        desk.approvals.until { it.size == 1 }
        desk.sessions.until { it?.singleOrNull()?.asking == 1 }
        assertFalse(Files.exists(work.resolve("made.txt")))
        desk.answer(desk.approvals.value.single(), yes = true)
        val done = desk.open.until { c -> c != null && !c.running && c.items.any { it is Item.Reply && it.text == "All done" } }!!
        assertTrue(done.approvals.isEmpty() && Files.exists(work.resolve("made.txt")))
        assertTrue(done.items.filterIsInstance<Item.Tool>().single().let { it.name == "bash" && !it.running && it.output != null })

        // Say something more: it is on the page at once, and there once when it has been taken.
        withContext(thread) { assertTrue(desk.send("hello there")) }
        val answered = desk.open.until { c -> c != null && !c.running && c.sending.isEmpty() && c.messages.size >= done.messages.size + 2 }!!
        assertEquals(1, answered.items.count { it is Item.You && it.text == "hello there" })

        // Stop something that goes on.
        withContext(thread) { desk.send("!bash sleep 60 ;; !say too late") }
        val sleeping = desk.open.until { it?.approvals?.isNotEmpty() == true }!!
        desk.answer(sleeping.approvals.single(), yes = true)
        desk.open.until { c -> c != null && c.items.any { it is Item.Tool && it.running } }
        desk.interrupt()
        desk.open.until { it?.running == false }

        desk.rename(id, "Named from a phone")
        desk.sessions.until { it?.singleOrNull()?.title == "Named from a phone" }
        assertEquals(id, withContext(thread) { desk.search("hello there") }.single().id)
        assertTrue(withContext(thread) { desk.models() }.any { it.provider == "mock" })
        desk.delete(id)
        desk.sessions.until { it?.isEmpty() == true }
        assertEquals(null, desk.open.value)
        assertEquals(null, desk.trouble.value)
    }

    @Test fun `what happened while it was away is there when it is back`() = runBlocking {
        val client = Client(jdk, paired())
        val desk = Desk(scope, client)
        withContext(thread) { desk.start() }
        desk.sessions.until { it != null }
        val id = withContext(thread) { desk.begin("$work", "the first thing", false) }
        withContext(thread) { desk.open(id) }
        val before = desk.open.until { c -> c != null && !c.running && c.messages.size >= 2 }!!
        withContext(thread) { desk.stop() }
        desk.connection.until { it == Connection.Off }
        withContext(thread) { assertFalse(desk.send("into nothing")) }
        narsil("run", "--session", id, "the second thing")
        withContext(thread) { desk.start() }
        val after = desk.open.until { c -> c != null && c.messages.size > before.messages.size }!!
        assertEquals(after.messages.map { it.id }.distinct(), after.messages.map { it.id })
        assertTrue(after.items.any { it is Item.You && it.text == "the second thing" })

        // The daemon is restarted under it, as `narsil update` does.
        narsil("restart")
        desk.connection.until { it !is Connection.Online }
        desk.connection.until { it is Connection.Online }
        narsil("phone", "forget", "Test phone")
        assertEquals("unpaired", (desk.connection.until { it is Connection.Refused } as Connection.Refused).why)
    }
}
