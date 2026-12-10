package app.shell.ui

import app.shell.protocol.AssistantMessageItem
import app.shell.protocol.CoreNotification
import app.shell.protocol.ItemAddedEvent
import app.shell.protocol.SessionEventParams
import app.shell.protocol.SessionState
import app.shell.protocol.StateChangedEvent
import app.shell.protocol.TextDeltaEvent
import app.shell.protocol.ToolCallItem
import app.shell.protocol.ToolStatus
import app.shell.protocol.ToolUpdatedEvent
import app.shell.protocol.A2uiMessageParams
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertSame
import kotlin.test.assertTrue
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonObject

class LayoutTest {
    /** UI-010 / UI-030: each boundary of section 5.2 lands in the right class. */
    @Test
    fun ui_010_width_class_boundaries() {
        val cases = mapOf(
            599f to WidthClass.Compact, 600f to WidthClass.Medium,
            839f to WidthClass.Medium, 840f to WidthClass.Expanded,
            1199f to WidthClass.Expanded, 1200f to WidthClass.Large,
            1599f to WidthClass.Large, 1600f to WidthClass.ExtraLarge,
        )
        for ((w, wc) in cases) assertEquals(wc, WidthClass.of(w), "$w dp")
    }

    @Test
    fun ui_010_panes_per_class() {
        assertEquals(listOf(Pane.Agent), layoutFor(400f, 800f).panes)
        assertEquals(Navigation.BottomBar, layoutFor(599f, 800f).navigation)
        assertEquals(listOf(Pane.Editor, Pane.Agent), layoutFor(700f, 800f).panes)
        assertEquals(listOf(Pane.Files, Pane.Editor), layoutFor(700f, 800f, focus = Pane.Files).panes)
        assertTrue(layoutFor(900f, 800f).collapsibleThird)
        val large = layoutFor(1300f, 900f)
        assertEquals(3, large.panes.size)
        assertTrue(large.bottomPanel)
        assertTrue(!layoutFor(1300f, 500f).bottomPanel, "short windows do not dock a bottom panel")
        assertEquals(Pane.Side, layoutFor(1700f, 900f).panes.last())
    }
}

class ReducerTest {
    private val base = sampleState()
    private val id = base.current!!

    private fun ev(e: app.shell.protocol.SessionEvent) = CoreNotification.Event(SessionEventParams(e, id))

    @Test
    fun ui_003_events_fold_into_immutable_state() {
        var s = Reducer.notification(base, ev(StateChangedEvent(state = SessionState.RUNNING)))
        s = Reducer.notification(s, ev(ItemAddedEvent(AssistantMessageItem(id = "a9", text = ""))))
        s = Reducer.notification(s, ev(TextDeltaEvent(delta = "Hel", itemId = "a9")))
        s = Reducer.notification(s, ev(TextDeltaEvent(delta = "lo", itemId = "a9")))
        s = Reducer.notification(s, ev(ToolUpdatedEvent(itemId = "t1", output = "ok", status = ToolStatus.FAILED)))
        val v = s.session!!
        assertEquals(SessionState.RUNNING, v.state)
        assertEquals("Hello", (v.items.last() as AssistantMessageItem).text)
        assertEquals(ToolStatus.FAILED, v.items.filterIsInstance<ToolCallItem>().single().status)
        assertEquals(SessionState.WAITING_ON_USER, base.session!!.state, "the old state is untouched")
    }

    @Test
    fun a2u_020_background_surfaces_go_to_the_inbox() {
        val msg = Json.parseToJsonElement("""{"version":"v1.0","createSurface":{"surfaceId":"bg-1","catalogId":"app:ide-catalog/v1"}}""")
        val s = Reducer.notification(base, CoreNotification.A2ui(A2uiMessageParams(inbox = true, message = msg, sessionId = id)))
        assertEquals(listOf("bg-1"), s.session!!.inbox)
        val other = Reducer.notification(base, CoreNotification.Unknown("future.thing", JsonObject(emptyMap())))
        assertSame(base, other)
    }
}
