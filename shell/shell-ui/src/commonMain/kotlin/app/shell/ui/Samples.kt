package app.shell.ui

import app.shell.a2ui.SurfaceRegistry
import app.shell.protocol.AssistantMessageItem
import app.shell.protocol.FsEntry
import app.shell.protocol.PermissionMode
import app.shell.protocol.SessionInfo
import app.shell.protocol.SessionState
import app.shell.protocol.SurfaceItem
import app.shell.protocol.ToolCallItem
import app.shell.protocol.ToolStatus
import app.shell.protocol.UsageInfo
import app.shell.protocol.UserMessageItem
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonObject

/** A representative state for previews and screenshot tests (UI-030). */
public fun sampleState(): ShellState {
    val reg = SurfaceRegistry()
    listOf(
        """{"version":"v1.0","createSurface":{"surfaceId":"approve-1","catalogId":"app:ide-catalog/v1"}}""",
        """{"version":"v1.0","updateComponents":{"surfaceId":"approve-1","components":[
          {"id":"root","component":"Card","child":"body"},
          {"id":"body","component":"Column","children":["cmd","actions"]},
          {"id":"cmd","component":"CommandApproval","command":"cargo test -p core-agent","cwd":"~/src/proot-ide","risk":"mutating"},
          {"id":"actions","component":"Row","children":["approve","deny"],"justify":"end"},
          {"id":"approve","component":"Button","child":"al","variant":"primary","action":{"event":{"name":"approve","context":{}}}},
          {"id":"al","component":"Text","text":"Run"},
          {"id":"deny","component":"Button","child":"dl","action":{"event":{"name":"deny","context":{}}}},
          {"id":"dl","component":"Text","text":"Deny"}]}}""",
        """{"version":"v1.0","updateDataModel":{"surfaceId":"approve-1","path":"/","value":{}}}""",
    ).forEach { reg.apply(Json.parseToJsonElement(it)) }
    val info = SessionInfo(
        contextFiles = listOf("AGENTS.md"),
        cwd = "/home/dev/src/proot-ide",
        model = "qwen3-coder:30b",
        permissionMode = PermissionMode.ASK,
        sessionFile = "/home/dev/.local/share/proot-ide/sessions/s.jsonl",
        sessionId = "3f2a9c1e-0000-4000-8000-000000000001",
        state = SessionState.WAITING_ON_USER,
        title = "Fix the flaky planner test",
        usage = UsageInfo(costUsd = 0.0, inputTokens = 18_240, outputTokens = 2_113),
    )
    val items = listOf(
        UserMessageItem(id = "u1", text = "The planner proptest fails sometimes. Find out why and fix it."),
        AssistantMessageItem(id = "a1", model = "qwen3-coder:30b", text = "I'll read the planner and run its tests."),
        ToolCallItem(arguments = buildJsonObject { put("path", JsonPrimitive("core/crates/core-infer/src/plan.rs")) }, id = "t1", status = ToolStatus.SUCCEEDED, toolName = "read"),
        AssistantMessageItem(id = "a2", model = "qwen3-coder:30b", text = "A coordinator smaller than its fixed overhead was not rejected. I fixed the check; now I'd like to run the tests."),
        SurfaceItem(answered = false, id = "i1", surfaceId = "approve-1"),
    )
    val root = info.cwd
    val tree = mapOf(
        root to listOf(
            FsEntry(isDir = true, name = "core", path = "$root/core"),
            FsEntry(isDir = true, name = "shell", path = "$root/shell"),
            FsEntry(isDir = true, name = "docs", path = "$root/docs"),
            FsEntry(isDir = false, name = "AGENTS.md", path = "$root/AGENTS.md", size = 812),
            FsEntry(isDir = false, name = "README.md", path = "$root/README.md", size = 4120),
        ),
        "$root/core" to listOf(FsEntry(isDir = true, name = "crates", path = "$root/core/crates"), FsEntry(isDir = false, name = "Cargo.toml", path = "$root/core/Cargo.toml")),
    )
    val code = """
        |/// Relative speed difference treated as a tie.
        |pub const TIE_TOLERANCE: f64 = 0.02;
        |
        |fn rank(plans: &mut [Plan]) {
        |    plans.sort_by(|a, b| {
        |        let (x, y) = (a.predicted_gen_tps, b.predicted_gen_tps);
        |        if (x - y).abs() <= TIE_TOLERANCE * x.max(y) {
        |            a.node_count().cmp(&b.node_count())
        |        } else {
        |            y.total_cmp(&x)
        |        }
        |    });
        |}
    """.trimMargin()
    return ShellState(
        connection = Connection.Connected("0.1.0", "linux", localOnly = true),
        sessions = mapOf(info.sessionId to SessionView(info, items, reg.all)),
        current = info.sessionId,
        tree = tree,
        expanded = setOf("$root/core"),
        openFile = OpenFile("$root/core/crates/core-infer/src/plan.rs", code, readOnly = false),
    )
}
