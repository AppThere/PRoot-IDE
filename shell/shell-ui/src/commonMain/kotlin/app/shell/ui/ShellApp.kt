package app.shell.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.sizeIn
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.NavigationBar
import androidx.compose.material3.NavigationBarItem
import androidx.compose.material3.NavigationRail
import androidx.compose.material3.NavigationRailItem
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.VerticalDivider
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.input.TextFieldValue
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import app.shell.a2ui.SurfaceView
import app.shell.editor.CodeEditor
import app.shell.protocol.AssistantMessageItem
import app.shell.protocol.NoticeItem
import app.shell.protocol.PermissionMode
import app.shell.protocol.SessionState
import app.shell.protocol.SurfaceItem
import app.shell.protocol.ToolCallItem
import app.shell.protocol.ToolStatus
import app.shell.protocol.UserMessageItem

private fun Pane.label(): String = when (this) {
    Pane.Files -> "Files"
    Pane.Editor -> "Editor"
    Pane.Agent -> "Agent"
    Pane.Side -> "Lanes"
}

/** The whole Shell, laid out by window width class (section 5.2). */
@Composable
public fun ShellApp(state: ShellState, intents: ShellIntents, modifier: Modifier = Modifier) {
    Surface(modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
        BoxWithConstraints(Modifier.fillMaxSize()) {
            val layout = layoutFor(maxWidth.value, maxHeight.value, state.focus)
            Column(Modifier.fillMaxSize().testTag("layout-${layout.widthClass.name}")) {
                Row(Modifier.weight(1f)) {
                    if (layout.navigation == Navigation.Rail) Rail(state, intents)
                    layout.panes.forEachIndexed { i, pane ->
                        if (i > 0) VerticalDivider()
                        val weight = when (pane) {
                            Pane.Files -> 0.22f
                            Pane.Side -> 0.2f
                            Pane.Editor -> 0.45f
                            Pane.Agent -> 0.38f
                        }
                        Box(Modifier.weight(if (layout.panes.size == 1) 1f else weight).fillMaxHeight().testTag("pane-${pane.name}")) {
                            PaneContent(pane, state, intents)
                        }
                    }
                }
                if (layout.bottomPanel) {
                    HorizontalDivider()
                    BottomPanel(state)
                }
                StatusBar(state)
                if (layout.navigation == Navigation.BottomBar) BottomBar(state, intents)
            }
        }
    }
}

@Composable
private fun Rail(state: ShellState, intents: ShellIntents) {
    NavigationRail(Modifier.fillMaxHeight()) {
        for (p in listOf(Pane.Agent, Pane.Editor, Pane.Files)) {
            NavigationRailItem(
                selected = state.focus == p,
                onClick = { intents.focus(p) },
                icon = { Text(p.label().take(1)) },
                label = { Text(p.label()) },
            )
        }
    }
}

@Composable
private fun BottomBar(state: ShellState, intents: ShellIntents) {
    NavigationBar {
        for (p in listOf(Pane.Agent, Pane.Editor, Pane.Files)) {
            NavigationBarItem(
                selected = state.focus == p,
                onClick = { intents.focus(p) },
                icon = { Text(p.label().take(1)) },
                label = { Text(p.label()) },
            )
        }
    }
}

@Composable
private fun PaneContent(pane: Pane, state: ShellState, intents: ShellIntents) {
    when (pane) {
        Pane.Files -> FilesPane(state, intents)
        Pane.Editor -> EditorPane(state, intents)
        Pane.Agent -> AgentPane(state, intents)
        Pane.Side -> SidePane(state, intents)
    }
}

@Composable
private fun PaneHeader(title: String, trailing: @Composable () -> Unit = {}) {
    val t = LocalTokens.current
    Row(
        Modifier.fillMaxWidth().padding(horizontal = t.spaceM, vertical = t.spaceS),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(title, style = MaterialTheme.typography.titleSmall, modifier = Modifier.weight(1f).semantics { heading() })
        trailing()
    }
}

@Composable
private fun FilesPane(state: ShellState, intents: ShellIntents) {
    val root = state.session?.info?.cwd
    Column(Modifier.fillMaxSize()) {
        PaneHeader(root?.substringAfterLast('/')?.substringAfterLast('\\') ?: "Files")
        if (root == null) {
            Text("Open a workspace to browse files.", Modifier.padding(LocalTokens.current.spaceM))
            return
        }
        val rows = remember(state.tree, state.expanded, root) { flatten(root, state, 0) }
        LazyColumn(Modifier.fillMaxSize()) {
            items(rows, key = { it.first.path }) { (e, depth) ->
                Row(
                    Modifier.fillMaxWidth().sizeIn(minHeight = 32.dp)
                        .clickable { if (e.isDir) intents.toggleDir(e.path) else intents.openFile(e.path) }
                        .padding(start = (12 + depth * 14).dp, end = 8.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Text(
                        (if (e.isDir) (if (e.path in state.expanded) "▾ " else "▸ ") else "  ") + e.name,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        style = MaterialTheme.typography.bodyMedium,
                    )
                }
            }
        }
    }
}

private fun flatten(dir: String, state: ShellState, depth: Int): List<Pair<app.shell.protocol.FsEntry, Int>> =
    state.tree[dir].orEmpty().filterNot { it.name == ".git" }.flatMap { e ->
        listOf(e to depth) + if (e.isDir && e.path in state.expanded) flatten(e.path, state, depth + 1) else emptyList()
    }

@Composable
private fun EditorPane(state: ShellState, intents: ShellIntents) {
    val f = state.openFile
    Column(Modifier.fillMaxSize()) {
        PaneHeader(f?.path?.substringAfterLast('/') ?: "Editor") {
            if (f?.readOnly == true) Text("read-only", style = MaterialTheme.typography.labelSmall)
            if (f?.dirty == true) Text("●", style = MaterialTheme.typography.labelSmall)
        }
        if (f == null) {
            Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) { Text("No file open", color = MaterialTheme.colorScheme.outline) }
            return
        }
        var value by remember(f.path) { mutableStateOf(TextFieldValue(f.text)) }
        CodeEditor(
            f.path,
            value,
            { value = it; intents.editFile(it.text) },
            Modifier.fillMaxSize(),
            readOnly = f.readOnly,
        )
    }
}

@Composable
private fun AgentPane(state: ShellState, intents: ShellIntents) {
    val t = LocalTokens.current
    val s = state.session
    Column(Modifier.fillMaxSize()) {
        PaneHeader(s?.info?.title?.ifBlank { null } ?: "Agent") {
            if (s != null) ModeMenu(s.info.permissionMode, intents)
        }
        if (s == null) {
            Box(Modifier.fillMaxSize().padding(t.spaceL), contentAlignment = Alignment.Center) {
                Text(
                    when (val c = state.connection) {
                        is Connection.Failed -> "Not connected to the Core: ${c.message}"
                        Connection.Connecting -> "Connecting to the Core…"
                        is Connection.Connected -> "No session. Start one from a workspace."
                    },
                )
            }
            return
        }
        val list = rememberLazyListState()
        LaunchedEffect(s.items.size) { if (s.items.isNotEmpty()) list.animateScrollToItem(s.items.size - 1) }
        LazyColumn(
            Modifier.weight(1f).fillMaxWidth().padding(horizontal = t.spaceM),
            state = list,
            verticalArrangement = Arrangement.spacedBy(t.spaceS),
        ) {
            items(s.items, key = { itemKey(it) }) { item -> TranscriptRow(item, s, intents) }
        }
        Composer(s, intents)
    }
}

private fun itemKey(i: app.shell.protocol.TranscriptItem): String = when (i) {
    is UserMessageItem -> i.id
    is AssistantMessageItem -> i.id
    is ToolCallItem -> i.id
    is SurfaceItem -> i.id
    is NoticeItem -> i.id
}

@Composable
private fun TranscriptRow(item: app.shell.protocol.TranscriptItem, s: SessionView, intents: ShellIntents) {
    val t = LocalTokens.current
    when (item) {
        is UserMessageItem -> Box(Modifier.fillMaxWidth(), contentAlignment = Alignment.CenterEnd) {
            Text(
                item.text,
                Modifier.background(MaterialTheme.colorScheme.surfaceVariant, MaterialTheme.shapes.medium).padding(t.spaceM),
            )
        }
        is AssistantMessageItem -> Column {
            item.thinking?.takeIf { it.isNotBlank() }?.let {
                Text(it, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.outline, maxLines = 3, overflow = TextOverflow.Ellipsis)
            }
            Text(item.text, style = MaterialTheme.typography.bodyMedium)
        }
        is ToolCallItem -> {
            val mark = when (item.status) {
                ToolStatus.PENDING_APPROVAL -> "?"
                ToolStatus.RUNNING -> "…"
                ToolStatus.SUCCEEDED -> "✓"
                ToolStatus.FAILED -> "✗"
                ToolStatus.DENIED -> "⊘"
            }
            val arg = item.arguments.toString().take(80)
            Text("$mark ${item.toolName} $arg", fontFamily = FontFamily.Monospace, style = MaterialTheme.typography.bodySmall, maxLines = 1, overflow = TextOverflow.Ellipsis)
        }
        is SurfaceItem -> s.surfaces[item.surfaceId]?.let { surface ->
            SurfaceView(
                surface,
                onData = { p, v -> intents.surfaceData(surface.id, p, v) },
                onAction = intents::surfaceAction,
                onOpenFile = { p, _ -> intents.openFile(p) },
            )
        }
        is NoticeItem -> Text(item.text, style = MaterialTheme.typography.labelMedium, color = if (item.level == app.shell.protocol.NoticeLevel.ERROR) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.outline)
    }
}

@Composable
private fun ModeMenu(mode: PermissionMode, intents: ShellIntents) {
    var open by remember { mutableStateOf(false) }
    Box {
        TextButton(onClick = { open = true }, modifier = Modifier.testTag("mode")) { Text(mode.wire.replace('_', ' ')) }
        DropdownMenu(open, onDismissRequest = { open = false }) {
            PermissionMode.entries.forEach { m ->
                DropdownMenuItem(text = { Text(m.wire.replace('_', ' ')) }, onClick = { open = false; intents.setMode(m) })
            }
        }
    }
}

@Composable
private fun Composer(s: SessionView, intents: ShellIntents) {
    val t = LocalTokens.current
    var text by remember { mutableStateOf("") }
    val buttons: @Composable () -> Unit = {
        val m = Modifier.sizeIn(minHeight = t.minTarget)
        if (s.busy) {
            OutlinedButton(onClick = { intents.steer(text); text = "" }, enabled = text.isNotBlank(), modifier = m) { Text("Steer", softWrap = false) }
            OutlinedButton(onClick = intents::abort, modifier = m.testTag("abort")) { Text("Stop", softWrap = false) }
        } else {
            OutlinedButton(onClick = { intents.prompt(text); text = "" }, enabled = text.isNotBlank(), modifier = m.testTag("send")) { Text("Send", softWrap = false) }
        }
    }
    val field: @Composable (Modifier) -> Unit = { m ->
        OutlinedTextField(
            text,
            { text = it },
            m.testTag("composer"),
            placeholder = { Text(if (s.busy) "Steer the agent…" else "Ask the agent…") },
            maxLines = 6,
        )
    }
    // Component-level decision from the space actually given (UI-010).
    BoxWithConstraints(Modifier.fillMaxWidth().padding(t.spaceS)) {
        if (maxWidth < 360.dp) {
            Column(verticalArrangement = Arrangement.spacedBy(t.spaceS)) {
                field(Modifier.fillMaxWidth())
                Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(t.spaceS, Alignment.End)) { buttons() }
            }
        } else {
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(t.spaceS)) {
                field(Modifier.weight(1f))
                buttons()
            }
        }
    }
}

@Composable
private fun SidePane(state: ShellState, intents: ShellIntents) {
    val t = LocalTokens.current
    Column(Modifier.fillMaxSize()) {
        PaneHeader("Sessions")
        state.sessions.values.forEach { v ->
            Row(
                Modifier.fillMaxWidth().clickable { intents.selectSession(v.info.sessionId) }.padding(horizontal = t.spaceM, vertical = t.spaceS),
            ) {
                Column(Modifier.weight(1f)) {
                    Text(v.info.title.ifBlank { v.info.sessionId.take(8) }, maxLines = 1, overflow = TextOverflow.Ellipsis)
                    Text(v.state.wire.replace('_', ' '), style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.outline)
                }
            }
        }
        HorizontalDivider()
        PaneHeader("Inbox")
        val inbox = state.sessions.values.flatMap { v -> v.inbox.mapNotNull { v.surfaces[it] } }
        if (inbox.isEmpty()) Text("Nothing waiting on you.", Modifier.padding(horizontal = t.spaceM), color = MaterialTheme.colorScheme.outline)
        inbox.forEach { surface ->
            SurfaceView(surface, onData = { p, v -> intents.surfaceData(surface.id, p, v) }, onAction = intents::surfaceAction, modifier = Modifier.padding(t.spaceS))
        }
    }
}

@Composable
private fun BottomPanel(state: ShellState) {
    val t = LocalTokens.current
    val running = state.session?.items?.filterIsInstance<ToolCallItem>()?.lastOrNull { it.toolName == "bash" }
    Column(Modifier.fillMaxWidth().height(120.dp).padding(horizontal = t.spaceM, vertical = t.spaceS)) {
        Text("Terminal", style = MaterialTheme.typography.labelLarge)
        Spacer(Modifier.height(t.spaceXs))
        Text(running?.output?.takeLast(2000) ?: "No command output yet.", fontFamily = FontFamily.Monospace, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
    }
}

@Composable
private fun StatusBar(state: ShellState) {
    val t = LocalTokens.current
    val s = state.session
    Row(
        Modifier.fillMaxWidth().background(MaterialTheme.colorScheme.surfaceVariant).padding(horizontal = t.spaceM, vertical = t.spaceXs).testTag("status"),
        horizontalArrangement = Arrangement.spacedBy(t.spaceL),
    ) {
        val conn = when (val c = state.connection) {
            is Connection.Connected -> "Core ${c.coreVersion}" + if (c.localOnly) " · local only" else ""
            Connection.Connecting -> "Connecting…"
            is Connection.Failed -> "Disconnected"
        }
        Text(conn, style = MaterialTheme.typography.labelSmall)
        if (s != null) {
            Text(s.info.model, style = MaterialTheme.typography.labelSmall)
            Text(
                when (s.state) {
                    SessionState.WAITING_ON_USER -> "waiting on you"
                    SessionState.WAITING_ON_JOB -> "waiting on a job"
                    else -> s.state.wire.replace('_', ' ')
                },
                style = MaterialTheme.typography.labelSmall,
            )
            Text("${s.info.usage.inputTokens + s.info.usage.outputTokens} tokens", style = MaterialTheme.typography.labelSmall)
        }
        state.error?.let { Text(it, style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.error, maxLines = 1, modifier = Modifier.width(400.dp)) }
    }
}
