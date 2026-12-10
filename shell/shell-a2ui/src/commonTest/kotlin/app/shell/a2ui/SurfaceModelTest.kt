package app.shell.a2ui

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertIs
import kotlin.test.assertNull
import kotlin.test.assertTrue
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonPrimitive

internal fun j(s: String): JsonElement = Json.parseToJsonElement(s)

/** Messages as core-a2ui's `approve_command` helper emits them. */
internal val approval: List<JsonElement> = listOf(
    j("""{"version":"1.0","createSurface":{"surfaceId":"s1","catalogId":"app:ide-catalog/v1"}}"""),
    j(
        """{"version":"1.0","updateComponents":{"surfaceId":"s1","components":[
        {"id":"root","component":"Card","child":"body"},
        {"id":"body","component":"Column","children":["cmd","always","actions"]},
        {"id":"cmd","component":"CommandApproval","command":"cargo test","cwd":"/ws","risk":"mutating"},
        {"id":"always","component":"CheckBox","label":"Always allow this command","value":{"@path":"/always"}},
        {"id":"actions","component":"Row","children":["approve","deny"],"justify":"end"},
        {"id":"approve","component":"Button","child":"approve-label","variant":"primary","action":{"event":{"name":"approve","context":{"always":{"@path":"/always"}}}}},
        {"id":"approve-label","component":"Text","text":"Run"},
        {"id":"deny","component":"Button","child":"deny-label","variant":"borderless","action":{"event":{"name":"deny","context":{}}}},
        {"id":"deny-label","component":"Text","text":"Deny"}]}}""",
    ),
    j("""{"version":"1.0","updateDataModel":{"surfaceId":"s1","path":"/","value":{"always":false}}}"""),
)

class SurfaceModelTest {
    @Test
    fun a2u_021_inputs_stay_local_until_an_action_fires() {
        val reg = SurfaceRegistry()
        approval.forEach { assertIs<ApplyResult.Updated>(reg.apply(it)) }
        val s0 = reg["s1"]!!
        assertTrue(s0.ready)
        assertEquals("""{"always":false}""", reg["s1"]!!.actionFor("approve")!!.context.toString())
        reg.setData("s1", "/always", JsonPrimitive(true))
        val action = reg["s1"]!!.actionFor("approve")!!
        assertEquals("approve", action.name)
        assertEquals("""{"always":true}""", action.context.toString())
        reg.markAnswered("s1")
        assertNull(reg["s1"]!!.actionFor("approve"), "answered surfaces are read-only")
        assertEquals("$ cargo test · Run · Deny", reg["s1"]!!.summary())
    }

    @Test
    fun a2u_012_unadvertised_catalogs_and_components_are_rejected() {
        val reg = SurfaceRegistry()
        assertIs<ApplyResult.Error>(reg.apply(j("""{"createSurface":{"surfaceId":"x","catalogId":"https://evil.example/catalog"}}""")))
        reg.apply(j("""{"createSurface":{"surfaceId":"b","catalogId":"https://a2ui.org/specification/v1_0/catalogs/basic/catalog.json"}}"""))
        reg.apply(j("""{"updateComponents":{"surfaceId":"b","components":[{"id":"root","component":"CommandApproval","command":"rm"},{"id":"t","component":"Text","text":"ok"}]}}"""))
        val b = reg["b"]!!
        assertEquals(listOf("root (CommandApproval)"), b.rejected, "IDE components are not in the basic catalog")
        assertTrue("t" in b.components)
    }

    @Test
    fun json_pointer_reads_and_writes() {
        var d: JsonElement = j("""{"a":{"b":[1,2]}}""")
        assertEquals(JsonPrimitive(2), JsonPointer.get(d, "/a/b/1"))
        d = JsonPointer.set(d, "/a/c~1d", JsonPrimitive("x"))
        assertEquals(JsonPrimitive("x"), JsonPointer.get(d, "/a/c~1d"))
        d = JsonPointer.set(d, "/choice", JsonArray(listOf(JsonPrimitive("sqlite"))))
        assertEquals("""["sqlite"]""", JsonPointer.get(d, "/choice").toString())
        assertNull(JsonPointer.get(d, "/missing/deep"))
    }

    @Test
    fun delete_removes_the_surface() {
        val reg = SurfaceRegistry()
        approval.forEach { reg.apply(it) }
        assertIs<ApplyResult.Deleted>(reg.apply(j("""{"deleteSurface":{"surfaceId":"s1"}}""")))
        assertNull(reg["s1"])
    }
}
