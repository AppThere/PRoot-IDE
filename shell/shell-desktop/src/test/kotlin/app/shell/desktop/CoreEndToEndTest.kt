package app.shell.desktop

import app.shell.protocol.CoreClient
import app.shell.protocol.CoreNotification
import app.shell.protocol.LocalTransport
import app.shell.protocol.PROTOCOL_VERSION
import app.shell.protocol.PermissionMode
import app.shell.protocol.SessionState
import java.io.File
import java.nio.file.Files
import java.util.concurrent.TimeUnit
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertTrue
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.async
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout

/** ARC-002 / ARC-010: the Kotlin Shell and the Rust Core over a real Unix socket. */
class CoreEndToEndTest {
    private val appd = File(System.getProperty("appd.path"))

    @Test
    fun shell_talks_to_appd_over_its_socket() {
        if (LocalTransport.isWindows || !appd.canExecute()) {
            println("skipped: build the Core first (cargo build -p appd)")
            return
        }
        val home = Files.createTempDirectory("proot-ide-e2e").toFile()
        val ws = File(home, "ws").apply { mkdirs() }
        File(ws, "hello.txt").writeText("hi\n")
        val pb = ProcessBuilder(appd.path).redirectErrorStream(true)
        pb.environment()["PROOT_IDE_HOME"] = home.path
        // Point the default provider at a closed port: the turn fails fast and cleanly.
        pb.environment()["OLLAMA_HOST"] = "127.0.0.1:9"
        val proc = pb.start()
        val socket = File(home, "run/appd.sock")
        val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
        try {
            val deadline = System.currentTimeMillis() + 15_000
            while (!socket.exists() && System.currentTimeMillis() < deadline) Thread.sleep(100)
            assertTrue(socket.exists(), "appd created its socket")
            runBlocking {
                withTimeout(30_000) {
                    val client = CoreClient(LocalTransport.connect(socket.path), scope)
                    val hello = client.hello("e2e")
                    assertEquals(PROTOCOL_VERSION, hello.protocolVersion)
                    val info = client.createSession(ws.path, mode = PermissionMode.READ_ONLY)
                    assertEquals(PermissionMode.READ_ONLY, info.permissionMode)
                    assertEquals("hello.txt", client.listDir(ws.canonicalPath).single().name)
                    assertEquals("hi\n", client.readFile(File(ws, "hello.txt").canonicalPath).text)
                    // A prompt streams events back while requests keep flowing.
                    val idle = async {
                        client.notifications.first {
                            it is CoreNotification.Event && it.params.event.let { e ->
                                e is app.shell.protocol.StateChangedEvent && e.state in setOf(SessionState.IDLE, SessionState.ERROR)
                            }
                        }
                    }
                    client.prompt(info.sessionId, "hello")
                    idle.await()
                    assertEquals(1, client.listSessions().size)
                    client.close()
                }
            }
        } finally {
            scope.cancel()
            proc.destroy()
            proc.waitFor(5, TimeUnit.SECONDS)
            home.deleteRecursively()
        }
    }
}
