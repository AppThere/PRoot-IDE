package app.shell.ui

import app.shell.a2ui.Surface
import app.shell.a2ui.SurfaceRegistry
import app.shell.protocol.AssistantMessageItem
import app.shell.protocol.CoreNotification
import app.shell.protocol.FsEntry
import app.shell.protocol.ItemAddedEvent
import app.shell.protocol.PermissionMode
import app.shell.protocol.SessionInfo
import app.shell.protocol.SessionSnapshot
import app.shell.protocol.SessionState
import app.shell.protocol.StateChangedEvent
import app.shell.protocol.TextDeltaEvent
import app.shell.protocol.ThinkingDeltaEvent
import app.shell.protocol.ToolCallItem
import app.shell.protocol.ToolUpdatedEvent
import app.shell.protocol.TranscriptItem
import app.shell.protocol.UsageEvent
import app.shell.protocol.UsageInfo

/** Connection to the Core as the user sees it. */
public sealed interface Connection {
    public data object Connecting : Connection

    public data class Connected(val coreVersion: String, val platform: String, val localOnly: Boolean) : Connection

    public data class Failed(val message: String) : Connection
}

/** One session's rendered state. Immutable: every change makes a new value (UI-003). */
public data class SessionView(
    val info: SessionInfo,
    val items: List<TranscriptItem> = emptyList(),
    val surfaces: Map<String, Surface> = emptyMap(),
    /** Surfaces raised by background lanes (A2U-020). */
    val inbox: List<String> = emptyList(),
) {
    val state: SessionState get() = info.state
    val busy: Boolean get() = state == SessionState.RUNNING || state == SessionState.WAITING_ON_JOB
}

public data class OpenFile(val path: String, val text: String, val readOnly: Boolean, val dirty: Boolean = false)

public data class ShellState(
    val connection: Connection = Connection.Connecting,
    val sessions: Map<String, SessionView> = emptyMap(),
    val current: String? = null,
    val tree: Map<String, List<FsEntry>> = emptyMap(),
    val expanded: Set<String> = emptySet(),
    val openFile: OpenFile? = null,
    val focus: Pane = Pane.Agent,
    val error: String? = null,
) {
    val session: SessionView? get() = current?.let { sessions[it] }
}

/** Pure reducers from Core notifications to state (UI-003). */
public object Reducer {
    public fun snapshot(state: ShellState, snap: SessionSnapshot): ShellState {
        val reg = SurfaceRegistry()
        snap.openSurfaces.forEach { reg.apply(it) }
        val view = SessionView(snap.info, snap.items, reg.all)
        return state.copy(sessions = state.sessions + (snap.info.sessionId to view), current = state.current ?: snap.info.sessionId)
    }

    public fun notification(state: ShellState, n: CoreNotification): ShellState = when (n) {
        is CoreNotification.Event -> {
            val id = n.params.sessionId
            val view = state.sessions[id]
            if (view == null) state else state.copy(sessions = state.sessions + (id to event(view, n.params.event)))
        }
        is CoreNotification.A2ui -> {
            val id = n.params.sessionId
            val view = state.sessions[id]
            if (view == null) {
                state
            } else {
                val reg = SurfaceRegistry(view.surfaces)
                reg.apply(n.params.message)
                val created = reg.all.keys - view.surfaces.keys
                val inbox = if (n.params.inbox == true) view.inbox + created else view.inbox
                state.copy(sessions = state.sessions + (id to view.copy(surfaces = reg.all, inbox = inbox)))
            }
        }
        is CoreNotification.Unknown -> state
    }

    public fun event(view: SessionView, e: app.shell.protocol.SessionEvent): SessionView = when (e) {
        is StateChangedEvent -> view.copy(info = view.info.copy(state = e.state))
        is ItemAddedEvent -> view.copy(items = view.items + e.item)
        is TextDeltaEvent -> view.copy(
            items = view.items.map { if (it is AssistantMessageItem && it.id == e.itemId) it.copy(text = it.text + e.delta) else it },
        )
        is ThinkingDeltaEvent -> view.copy(
            items = view.items.map {
                if (it is AssistantMessageItem && it.id == e.itemId) it.copy(thinking = (it.thinking ?: "") + e.delta) else it
            },
        )
        is ToolUpdatedEvent -> view.copy(
            items = view.items.map { if (it is ToolCallItem && it.id == e.itemId) it.copy(status = e.status, output = e.output ?: it.output) else it },
        )
        is UsageEvent -> view.copy(info = view.info.copy(usage = e.usage))
        else -> view
    }
}

/** What composables may ask for; the store turns intents into Core requests (UI-003). */
public interface ShellIntents {
    public fun selectSession(id: String)
    public fun newSession(cwd: String)
    public fun prompt(text: String)
    public fun steer(text: String)
    public fun abort()
    public fun setMode(mode: PermissionMode)
    public fun surfaceData(surfaceId: String, path: String, value: kotlinx.serialization.json.JsonElement)
    public fun surfaceAction(action: app.shell.a2ui.SurfaceAction)
    public fun toggleDir(path: String)
    public fun openFile(path: String)
    public fun editFile(text: String)
    public fun focus(pane: Pane)
}

/** Does nothing; for previews and screenshot tests. */
public object NoIntents : ShellIntents {
    override fun selectSession(id: String) {}
    override fun newSession(cwd: String) {}
    override fun prompt(text: String) {}
    override fun steer(text: String) {}
    override fun abort() {}
    override fun setMode(mode: PermissionMode) {}
    override fun surfaceData(surfaceId: String, path: String, value: kotlinx.serialization.json.JsonElement) {}
    override fun surfaceAction(action: app.shell.a2ui.SurfaceAction) {}
    override fun toggleDir(path: String) {}
    override fun openFile(path: String) {}
    override fun editFile(text: String) {}
    override fun focus(pane: Pane) {}
}

public fun emptyUsage(): UsageInfo = UsageInfo(costUsd = 0.0, inputTokens = 0, outputTokens = 0)
