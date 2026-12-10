package app.shell.protocol

import java.io.BufferedReader
import java.io.InputStream
import java.io.InputStreamReader
import java.io.OutputStream
import java.io.RandomAccessFile
import java.net.StandardProtocolFamily
import java.net.UnixDomainSocketAddress
import java.nio.channels.Channels
import java.nio.channels.SocketChannel
import java.nio.file.Path
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.channels.awaitClose
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.callbackFlow
import kotlinx.coroutines.flow.flowOn
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext

/** LF-delimited lines over a blocking stream pair. */
public class StreamTransport(
    input: InputStream,
    private val output: OutputStream,
    private val onClose: () -> Unit = {},
) : LineTransport {
    private val reader = BufferedReader(InputStreamReader(input, Charsets.UTF_8))
    private val writeLock = Mutex()

    override val incoming: Flow<String> = callbackFlow {
        val job = launch(Dispatchers.IO) {
            while (true) {
                val line = runCatching { reader.readLine() }.getOrNull() ?: break
                send(line)
            }
            close()
        }
        awaitClose { job.cancel() }
    }.flowOn(Dispatchers.IO)

    override suspend fun send(line: String) {
        writeLock.withLock {
            withContext(Dispatchers.IO) {
                output.write((line + "\n").toByteArray(Charsets.UTF_8))
                output.flush()
            }
        }
    }

    override suspend fun close() {
        withContext(Dispatchers.IO) {
            runCatching { output.close() }
            onClose()
        }
    }
}

/** Connects to `appd` on this machine (ARC-002). */
public object LocalTransport {
    public val isWindows: Boolean = System.getProperty("os.name").lowercase().contains("win")

    /** The per-user endpoint `appd` serves, matching its own discovery. */
    public fun defaultEndpoint(): String {
        if (isWindows) return "\\\\.\\pipe\\proot-ide-" + (System.getenv("USERNAME") ?: "user")
        val home = System.getenv("PROOT_IDE_HOME")
        if (home != null) return Path.of(home, "run", "appd.sock").toString()
        val os = System.getProperty("os.name").lowercase()
        return if (os.contains("mac")) {
            // directories::ProjectDirs has no runtime dir on macOS; appd falls back to data/run.
            Path.of(System.getProperty("user.home"), "Library", "Application Support", "proot-ide", "run", "appd.sock").toString()
        } else {
            val runtime = System.getenv("XDG_RUNTIME_DIR")
            if (runtime != null) {
                Path.of(runtime, "proot-ide", "appd.sock").toString()
            } else {
                val data = System.getenv("XDG_DATA_HOME") ?: Path.of(System.getProperty("user.home"), ".local", "share").toString()
                Path.of(data, "proot-ide", "run", "appd.sock").toString()
            }
        }
    }

    /** Opens the endpoint, or throws if no Core is listening. */
    public fun connect(endpoint: String = defaultEndpoint()): LineTransport {
        if (isWindows) {
            val pipe = RandomAccessFile(endpoint, "rw")
            val input = Channels.newInputStream(pipe.channel)
            val output = Channels.newOutputStream(pipe.channel)
            return StreamTransport(input, output) { runCatching { pipe.close() } }
        }
        val channel = SocketChannel.open(StandardProtocolFamily.UNIX)
        channel.connect(UnixDomainSocketAddress.of(endpoint))
        return StreamTransport(Channels.newInputStream(channel), Channels.newOutputStream(channel)) {
            runCatching { channel.close() }
        }
    }
}
