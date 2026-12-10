package app.shell.protocol

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFailsWith
import kotlin.test.assertIs
import kotlin.test.assertTrue
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.async
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.consumeAsFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.test.runTest
import kotlinx.serialization.json.int
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive

/** A fake Core: the test reads what the client sent and writes replies. */
private class FakeTransport : LineTransport {
    val toCore = Channel<String>(Channel.UNLIMITED)
    val fromCore = Channel<String>(Channel.UNLIMITED)
    override val incoming: Flow<String> = fromCore.consumeAsFlow()

    override suspend fun send(line: String) {
        toCore.send(line)
    }

    override suspend fun close() {
        fromCore.close()
    }

    suspend fun replyTo(result: String) {
        val req = ProtocolJson.parseToJsonElement(toCore.receive()).jsonObject
        val id = req["id"]!!.jsonPrimitive.int
        fromCore.send("""{"jsonrpc":"2.0","id":$id,"result":$result}""")
    }
}

class CoreClientTest {
    @Test
    fun arc_010_requests_match_responses_and_notifications_flow() = runTest {
        val t = FakeTransport()
        val client = CoreClient(t, backgroundScope)
        val note = async(start = CoroutineStart.UNDISPATCHED) { client.notifications.first() }
        val prompt = async { client.prompt("s1", "hi") }
        t.fromCore.send("""{"jsonrpc":"2.0","method":"session.event","params":{"sessionId":"s1","event":{"type":"text_delta","itemId":"i1","delta":"Hel"}}}""")
        t.replyTo("""{"disposition":"queued"}""")
        assertEquals(PromptDisposition.QUEUED, prompt.await())
        val n = assertIs<CoreNotification.Event>(note.await())
        val delta = assertIs<TextDeltaEvent>(n.params.event)
        assertEquals("Hel", delta.delta)
    }

    @Test
    fun arc_012_newer_notifications_are_kept_not_fatal() = runTest {
        val t = FakeTransport()
        val client = CoreClient(t, backgroundScope)
        val note = async(start = CoroutineStart.UNDISPATCHED) { client.notifications.first() }
        t.fromCore.send("""{"jsonrpc":"2.0","method":"diagnostics.published","params":{"uri":"x"}}""")
        val u = assertIs<CoreNotification.Unknown>(note.await())
        assertEquals("diagnostics.published", u.method)
    }

    @Test
    fun arc_012_refuses_a_core_with_another_major_version() = runTest {
        val t = FakeTransport()
        val client = CoreClient(t, backgroundScope)
        val hello = async { runCatching { client.hello("test") } }
        t.replyTo("""{"a2uiCatalogs":[],"coreVersion":"9.0.0","localOnly":false,"platform":"linux","protocolVersion":"9.0.0"}""")
        val e = assertIs<RpcException>(hello.await().exceptionOrNull())
        assertEquals(RpcException.INCOMPATIBLE_VERSION, e.code)
        assertTrue(isCompatible("0.1.0", "0.4.2"))
    }

    @Test
    fun errors_become_exceptions() = runTest {
        val t = FakeTransport()
        val client = CoreClient(t, backgroundScope)
        val call = async { runCatching { client.snapshot("nope") } }
        val req = ProtocolJson.parseToJsonElement(t.toCore.receive()).jsonObject
        assertEquals("session.get", req["method"]!!.jsonPrimitive.content)
        t.fromCore.send("""{"jsonrpc":"2.0","id":${req["id"]},"error":{"code":-32001,"message":"no session nope"}}""")
        val e = assertIs<RpcException>(call.await().exceptionOrNull())
        assertEquals(RpcException.NOT_FOUND, e.code)
        assertFailsWith<IllegalStateException> { error("sanity") }
    }
}
