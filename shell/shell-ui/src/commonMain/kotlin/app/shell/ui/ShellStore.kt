package app.shell.ui

import app.shell.a2ui.SurfaceAction
import app.shell.a2ui.SurfaceRegistry
import app.shell.protocol.A2uiActionParams
import app.shell.protocol.CoreClient
import app.shell.protocol.PermissionMode
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.serialization.json.JsonElement

/**
 * Owns the Core connection: notifications flow into [state]; intents become
 * requests. The only class in the UI that touches the transport (UI-003).
 */
public class ShellStore(
    private val client: CoreClient,
    private val scope: CoroutineScope,
    private val clientName: String,
) : ShellIntents {
    private val _state = MutableStateFlow(ShellState())
    public val state: StateFlow<ShellState> = _state.asStateFlow()

    /** Says hello, attaches to every running session and follows notifications. */
    public fun start(initialWorkspace: String?) {
        scope.launch {
            client.notifications.collect { n -> _state.update { Reducer.notification(it, n) } }
        }
        scope.launch {
            try {
                val hello = client.hello(clientName)
                _state.update { it.copy(connection = Connection.Connected(hello.coreVersion, hello.platform, hello.localOnly)) }
                // A reattaching Shell picks up sessions that kept running (ARC-002).
                for (info in client.listSessions()) {
                    val snap = client.snapshot(info.sessionId)
                    _state.update { Reducer.snapshot(it, snap) }
                }
                if (_state.value.sessions.isEmpty() && initialWorkspace != null) newSession(initialWorkspace)
                _state.value.session?.let { loadDir(it.info.cwd) }
            } catch (e: Exception) {
                _state.update { it.copy(connection = Connection.Failed(e.message ?: e.toString())) }
            }
        }
    }

    private fun attempt(block: suspend () -> Unit) {
        scope.launch {
            try {
                block()
            } catch (e: Exception) {
                _state.update { it.copy(error = e.message ?: e.toString()) }
            }
        }
    }

    private fun currentId(): String? = _state.value.current

    override fun selectSession(id: String) {
        _state.update { it.copy(current = id) }
        _state.value.session?.let { loadDir(it.info.cwd) }
    }

    override fun newSession(cwd: String): Unit = attempt {
        val info = client.createSession(cwd)
        val snap = client.snapshot(info.sessionId)
        _state.update { Reducer.snapshot(it, snap).copy(current = info.sessionId) }
        loadDir(info.cwd)
    }

    override fun prompt(text: String): Unit = attempt { currentId()?.let { client.prompt(it, text) } }

    override fun steer(text: String): Unit = attempt { currentId()?.let { client.steer(it, text) } }

    override fun abort(): Unit = attempt { currentId()?.let { client.abort(it) } }

    override fun setMode(mode: PermissionMode): Unit = attempt {
        val id = currentId() ?: return@attempt
        client.setMode(id, mode)
        _state.update { s ->
            val v = s.sessions[id] ?: return@update s
            s.copy(sessions = s.sessions + (id to v.copy(info = v.info.copy(permissionMode = mode))))
        }
    }

    override fun surfaceData(surfaceId: String, path: String, value: JsonElement) {
        val id = currentId() ?: return
        _state.update { s ->
            val v = s.sessions[id] ?: return@update s
            val reg = SurfaceRegistry(v.surfaces)
            reg.setData(surfaceId, path, value)
            s.copy(sessions = s.sessions + (id to v.copy(surfaces = reg.all)))
        }
    }

    override fun surfaceAction(action: SurfaceAction): Unit = attempt {
        val id = currentId() ?: return@attempt
        client.a2uiAction(A2uiActionParams(action.context, action.name, id, action.sourceComponentId, action.surfaceId))
        _state.update { s ->
            val v = s.sessions[id] ?: return@update s
            val reg = SurfaceRegistry(v.surfaces)
            reg.markAnswered(action.surfaceId)
            s.copy(sessions = s.sessions + (id to v.copy(surfaces = reg.all, inbox = v.inbox - action.surfaceId)))
        }
    }

    private fun loadDir(path: String): Unit = attempt {
        val entries = client.listDir(path)
        _state.update { it.copy(tree = it.tree + (path to entries)) }
    }

    override fun toggleDir(path: String) {
        val open = path in _state.value.expanded
        _state.update { it.copy(expanded = if (open) it.expanded - path else it.expanded + path) }
        if (!open && path !in _state.value.tree) loadDir(path)
    }

    override fun openFile(path: String): Unit = attempt {
        val f = client.readFile(path)
        _state.update { it.copy(openFile = OpenFile(f.path, f.text, f.readOnly), focus = if (it.focus == Pane.Files) Pane.Editor else it.focus) }
    }

    override fun editFile(text: String) {
        _state.update { s -> s.openFile?.let { s.copy(openFile = it.copy(text = text, dirty = true)) } ?: s }
    }

    override fun focus(pane: Pane) {
        _state.update { it.copy(focus = pane) }
    }
}
