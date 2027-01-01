package io.github.alexsjones.narsil.core

import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class WireTest {
    private fun json(text: String) = Json.parseToJsonElement(text) as JsonObject
    private fun push(event: String, session: String = "s") = Push.of(json("""{"root":"s","session":"$session","agent":null,"event":$event}"""))

    @Test fun `a pairing link is read, and nothing else is taken for one`() {
        assertEquals(PairingLink("mac.tail1.ts.net", 4517, "abc"), PairingLink.parse(" narsil://pair?host=mac.tail1.ts.net&port=4517&code=abc\n"))
        for (wrong in listOf(
            "", "hello", "https://pair?host=a&port=1&code=c", "narsil://other?host=a&port=1&code=c", "narsil://pair?host=a&port=1", "narsil://pair?host=a&port=99999&code=c",
            "narsil://pair?host=a/b&port=1&code=c", "narsil://pair?host=user@evil&port=1&code=c", "narsil://pair?host=&port=1&code=c",
        )) assertNull(wrong, PairingLink.parse(wrong))
    }

    @Test fun `a token is not printed`() = assertFalse("secret" in Paired("h", 1, "secret", "mac").toString())

    @Test fun `what the app does not know is passed over`() {
        assertNull(push("""{"type":"something_new","x":1}"""))
        assertEquals(Message(4, false, "message", listOf(Block.Text("hi"))), Message.of(json("""{"id":4,"role":"assistant","kind":"message","new":1,"blocks":[{"type":"raw"},{"type":"text","text":"hi"}]}""")))
    }

    private val start = Conversation(SessionRow("s", "", "/w", "g", "p/m", false, 0, 0))
    private fun Conversation.then(vararg events: String) = events.fold(this) { c, e -> c.after(push(e)!!) }
    private fun message(id: Int, role: String, blocks: String, kind: String = "message") = """{"type":"message","msg":{"id":$id,"role":"$role","kind":"$kind","blocks":[$blocks]}}"""

    @Test fun `a turn is shown as it happens and the same when it is read afterwards`() {
        val call = """{"type":"tool_use","id":"t1","name":"bash","input":{"command":"ls\nmore"}}"""
        val sent = start.copy(sending = listOf("list it"))
        val asked = sent.then(message(1, "user", """{"type":"text","text":"list it"}"""), """{"type":"run_state","state":"running"}""", """{"type":"text_delta","text":"Loo"}""", """{"type":"text_delta","text":"king"}""")
        assertEquals(listOf("list it", "Looking"), asked.items.map { if (it is Item.You) it.text else (it as Item.Reply).text })
        assertTrue(asked.running)
        val working = asked.then(message(2, "assistant", """{"type":"text","text":"Looking"},$call"""), """{"type":"tool_start","id":"t1","name":"bash","input":{"command":"ls"}}""")
        assertEquals(1, working.items.count { it is Item.Reply })
        assertEquals(Item.Tool("tt1", "bash", "ls", "command:\nls\nmore", null, false, true), working.items.last())
        val done = working.then(
            """{"type":"tool_end","id":"t1","is_error":false,"output":"a.txt"}""",
            message(3, "user", """{"type":"tool_result","tool_use_id":"t1","content":"a.txt","is_error":false}"""),
            message(4, "assistant", """{"type":"text","text":"One file."}"""), """{"type":"run_state","state":"idle"}""",
        )
        assertEquals("a.txt", (done.items[2] as Item.Tool).output)
        assertEquals(done.items, start.with(done.messages).items)
        // From the end backwards, with a part that begins between a call and its result.
        val late = start.with(done.messages.takeLast(2))
        assertEquals(listOf("One file."), late.items.map { (it as Item.Reply).text })
        assertEquals(done.items, late.with(done.messages.take(2)).items)
        // Said twice, it is shown once.
        assertEquals(done.items, done.with(done.messages).items)
    }

    @Test fun `questions come and go, and another session's talk is not shown`() {
        val asked = start.then("""{"type":"approval","id":"a","tool":"bash","summary":"run: ls"}""", """{"type":"approval","id":"a","tool":"bash","summary":"run: ls"}""")
        assertEquals(listOf("a"), asked.approvals.map { it.id })
        assertTrue(asked.then("""{"type":"approval_done","id":"a"}""").approvals.isEmpty())
        assertEquals(start, start.after(push("""{"type":"text_delta","text":"x"}""", session = "helper")!!))
        // A subagent's question is the session's to answer.
        assertEquals(1, start.after(push("""{"type":"approval","id":"b","tool":"bash","summary":"x"}""", session = "helper")!!).approvals.size)
        assertEquals("paused", start.then("""{"type":"goal","goal":{"id":"g","objective":"o","status":"paused"}}""").goal?.status)
        assertNull(start.then("""{"type":"goal","goal":{"id":"other","objective":"o","status":"paused"}}""").goal)
    }
}
