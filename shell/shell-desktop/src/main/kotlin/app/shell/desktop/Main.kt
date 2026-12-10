package app.shell.desktop

import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Window
import androidx.compose.ui.window.application
import androidx.compose.ui.window.rememberWindowState
import app.shell.protocol.CoreClient
import app.shell.protocol.LineTransport
import app.shell.protocol.LocalTransport
import app.shell.ui.ShellApp
import app.shell.ui.ShellStore
import app.shell.ui.ShellTheme
import app.shell.ui.ThemeMode
import java.io.File
import java.util.concurrent.TimeUnit

/** Finds the `appd` binary: $PROOT_IDE_APPD, next to this app, or on PATH. */
internal fun findAppd(): File? {
    System.getenv("PROOT_IDE_APPD")?.let { File(it) }?.takeIf { it.canExecute() }?.let { return it }
    val exe = if (LocalTransport.isWindows) "appd.exe" else "appd"
    val beside = System.getProperty("compose.application.resources.dir")?.let { File(it, exe) }
    if (beside?.canExecute() == true) return beside
    return System.getenv("PATH").orEmpty().split(File.pathSeparatorChar).map { File(it, exe) }.firstOrNull { it.canExecute() }
}

/** Asks appd where it listens, so Shell and Core always agree. */
internal fun endpointFrom(appd: File): String? = runCatching {
    val p = ProcessBuilder(appd.path, "--print-paths").redirectErrorStream(true).start()
    p.waitFor(5, TimeUnit.SECONDS)
    p.inputStream.bufferedReader().readLines().firstOrNull { it.startsWith("endpoint:") }?.substringAfter(':')?.trim()
}.getOrNull()

/**
 * Attaches to a running Core, or starts `appd` detached so agents outlive the
 * window (ARC-002).
 */
internal fun connectOrStart(): LineTransport {
    val appd = findAppd()
    val endpoint = appd?.let(::endpointFrom) ?: LocalTransport.defaultEndpoint()
    runCatching { return LocalTransport.connect(endpoint) }
    requireNotNull(appd) { "No Core is running at $endpoint and appd was not found. Install appd or set PROOT_IDE_APPD." }
    ProcessBuilder(appd.path)
        .redirectOutput(ProcessBuilder.Redirect.DISCARD)
        .redirectError(ProcessBuilder.Redirect.DISCARD)
        .start()
    val deadline = System.currentTimeMillis() + 10_000
    var last: Throwable? = null
    while (System.currentTimeMillis() < deadline) {
        try {
            return LocalTransport.connect(endpoint)
        } catch (e: Exception) {
            last = e
            Thread.sleep(200)
        }
    }
    throw IllegalStateException("appd did not start listening at $endpoint", last)
}

public fun main(args: Array<String>): Unit = application {
    val workspace = args.firstOrNull() ?: System.getProperty("user.dir")
    val theme = when (System.getenv("PROOT_IDE_THEME")) {
        "light" -> ThemeMode.Light
        "high-contrast" -> ThemeMode.HighContrast
        else -> ThemeMode.Dark
    }
    val scope = rememberCoroutineScope()
    val store = remember {
        val transport = runCatching { connectOrStart() }
        transport.fold(
            onSuccess = { ShellStore(CoreClient(it, scope), scope, "desktop-shell") },
            onFailure = { e -> ShellStore(CoreClient(FailedTransport(e), scope), scope, "desktop-shell") },
        )
    }
    LaunchedEffect(store) { store.start(workspace) }
    val state by store.state.collectAsState()
    Window(
        onCloseRequest = ::exitApplication,
        title = "PRoot IDE",
        state = rememberWindowState(width = 1440.dp, height = 900.dp),
    ) {
        ShellTheme(theme) { ShellApp(state, store) }
    }
}

/** A transport that reports why the Core could not be reached. */
private class FailedTransport(private val cause: Throwable) : LineTransport {
    override val incoming: kotlinx.coroutines.flow.Flow<String> = kotlinx.coroutines.flow.emptyFlow()

    override suspend fun send(line: String): Unit = throw IllegalStateException(cause.message ?: "Core unavailable", cause)

    override suspend fun close() {}
}
