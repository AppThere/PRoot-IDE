package app.shell.a2ui

import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import kotlin.test.assertEquals
import org.junit.Rule
import org.junit.Test

class SurfaceViewTest {
    @get:Rule
    val rule = createComposeRule()

    @Test
    fun a2u_010_approval_renders_natively_and_sends_resolved_context() {
        val reg = SurfaceRegistry()
        approval.forEach { reg.apply(it) }
        var surface by mutableStateOf(reg["s1"]!!)
        val sent = mutableListOf<SurfaceAction>()
        rule.setContent {
            MaterialTheme {
                SurfaceView(
                    surface,
                    onData = { p, v -> reg.setData("s1", p, v); surface = reg["s1"]!! },
                    onAction = { sent += it; reg.markAnswered("s1"); surface = reg["s1"]!! },
                )
            }
        }
        rule.onNodeWithText("$ cargo test").assertExists()
        rule.onNodeWithText("Always allow this command").performClick()
        rule.onNodeWithTag("action-approve").performClick()
        assertEquals(1, sent.size)
        assertEquals("""{"always":true}""", sent[0].context.toString())
        rule.onNodeWithTag("action-deny").assertIsNotEnabled()
        rule.onNodeWithText("Answered").assertExists()
    }

    @Test
    fun a2u_010_choice_picker_writes_a_selection_list() {
        val reg = SurfaceRegistry()
        reg.apply(j("""{"createSurface":{"surfaceId":"c","catalogId":"app:ide-catalog/v1"}}"""))
        reg.apply(
            j(
                """{"updateComponents":{"surfaceId":"c","components":[
                {"id":"root","component":"Column","children":["q","picker","submit"]},
                {"id":"q","component":"Text","text":"Which database?","variant":"h4"},
                {"id":"picker","component":"ChoicePicker","options":[{"label":"SQLite","value":"sqlite"},{"label":"Postgres","value":"pg"}],"value":{"path":"/choice"},"variant":"mutuallyExclusive"},
                {"id":"submit","component":"Button","child":"sl","action":{"event":{"name":"submit","context":{"choice":{"path":"/choice"}}}}},
                {"id":"sl","component":"Text","text":"Answer"}]}}""",
            ),
        )
        reg.apply(j("""{"updateDataModel":{"surfaceId":"c","path":"/","value":{}}}"""))
        var surface by mutableStateOf(reg["c"]!!)
        var sent: SurfaceAction? = null
        rule.setContent {
            MaterialTheme {
                SurfaceView(surface, onData = { p, v -> reg.setData("c", p, v); surface = reg["c"]!! }, onAction = { sent = it })
            }
        }
        rule.onNodeWithTag("option-picker-1").performClick()
        rule.onNodeWithTag("action-submit").performClick()
        assertEquals("""{"choice":["pg"]}""", sent!!.context.toString())
    }
}
