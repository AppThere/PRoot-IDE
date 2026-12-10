package app.shell.a2ui

import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.booleanOrNull
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.doubleOrNull
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive

/** Catalogs this renderer implements (A2U-012). Must match the Core's IDs. */
public object Catalogs {
    public const val BASIC: String = "https://a2ui.org/specification/v1_0/catalogs/basic/catalog.json"
    public const val IDE: String = "app:ide-catalog/v1"
    public val SUPPORTED: Set<String> = setOf(BASIC, IDE)

    public val BASIC_COMPONENTS: Set<String> = setOf(
        "Text", "Image", "Icon", "Video", "AudioPlayer", "Row", "Column", "List", "Card", "Tabs",
        "Divider", "Modal", "Button", "CheckBox", "TextField", "DateTimeInput", "ChoicePicker", "Slider",
    )
    public val IDE_COMPONENTS: Set<String> = setOf(
        "CodeSnippet", "DiffHunk", "FileRef", "SymbolPicker", "FilePicker", "CommandApproval", "TestResult",
    )

    public fun components(catalogId: String): Set<String> = when (catalogId) {
        BASIC -> BASIC_COMPONENTS
        // The IDE catalog extends the basic one.
        IDE -> BASIC_COMPONENTS + IDE_COMPONENTS
        else -> emptySet()
    }
}

/** One A2UI surface: its flat component map and local data model (A2U-021). */
public data class Surface(
    val id: String,
    val catalogId: String,
    val components: Map<String, JsonObject> = emptyMap(),
    val data: JsonElement = JsonObject(emptyMap()),
    val answered: Boolean = false,
    /** Components the renderer refused (unknown or from an unadvertised catalog). */
    val rejected: List<String> = emptyList(),
) {
    public val root: JsonObject? get() = components["root"]

    /** Ready to draw: components and a root are present. */
    public val ready: Boolean get() = root != null
}

public sealed interface ApplyResult {
    public data class Updated(val surfaceId: String) : ApplyResult

    public data class Deleted(val surfaceId: String) : ApplyResult

    public data class Error(val message: String) : ApplyResult
}

/** Applies agent-to-renderer messages (v1.0, and v0.9.x shapes) to surfaces. */
public class SurfaceRegistry(initial: Map<String, Surface> = emptyMap()) {
    private val surfaces = initial.toMutableMap()

    public val all: Map<String, Surface> get() = surfaces.toMap()

    public operator fun get(id: String): Surface? = surfaces[id]

    public fun apply(message: JsonElement): ApplyResult {
        val m = message as? JsonObject ?: return ApplyResult.Error("message is not an object")
        m["createSurface"]?.jsonObject?.let { c ->
            val id = c.str("surfaceId") ?: return ApplyResult.Error("createSurface without surfaceId")
            val catalog = c.str("catalogId") ?: Catalogs.BASIC
            if (catalog !in Catalogs.SUPPORTED) return ApplyResult.Error("catalog $catalog is not supported")
            surfaces[id] = Surface(id, catalog)
            return ApplyResult.Updated(id)
        }
        m["deleteSurface"]?.jsonObject?.let { d ->
            val id = d.str("surfaceId") ?: return ApplyResult.Error("deleteSurface without surfaceId")
            surfaces.remove(id)
            return ApplyResult.Deleted(id)
        }
        m["updateComponents"]?.jsonObject?.let { u ->
            val id = u.str("surfaceId") ?: return ApplyResult.Error("updateComponents without surfaceId")
            val s = surfaces[id] ?: return ApplyResult.Error("unknown surface $id")
            val allowed = Catalogs.components(s.catalogId)
            val comps = s.components.toMutableMap()
            val rejected = s.rejected.toMutableList()
            for (c in u["components"]?.jsonArray.orEmpty()) {
                val o = c as? JsonObject ?: continue
                val cid = o.str("id") ?: continue
                val type = o.str("component") ?: continue
                if (type !in allowed) {
                    rejected += "$cid ($type)"
                    continue
                }
                comps[cid] = o
            }
            surfaces[id] = s.copy(components = comps, rejected = rejected)
            return ApplyResult.Updated(id)
        }
        m["updateDataModel"]?.jsonObject?.let { u ->
            val id = u.str("surfaceId") ?: return ApplyResult.Error("updateDataModel without surfaceId")
            val s = surfaces[id] ?: return ApplyResult.Error("unknown surface $id")
            val path = u.str("path") ?: "/"
            surfaces[id] = s.copy(data = JsonPointer.set(s.data, path, u["value"] ?: JsonNull))
            return ApplyResult.Updated(id)
        }
        return ApplyResult.Error("unknown message ${m.keys}")
    }

    /** Local input: writes stay on the device until an action fires (A2U-021). */
    public fun setData(surfaceId: String, path: String, value: JsonElement) {
        val s = surfaces[surfaceId] ?: return
        surfaces[surfaceId] = s.copy(data = JsonPointer.set(s.data, path, value))
    }

    public fun markAnswered(surfaceId: String) {
        surfaces[surfaceId]?.let { surfaces[surfaceId] = it.copy(answered = true) }
    }
}

/** RFC 6901 JSON Pointer over immutable JSON. */
public object JsonPointer {
    private fun tokens(path: String): List<String> =
        if (path == "/" || path.isEmpty()) emptyList()
        else path.removePrefix("/").split('/').map { it.replace("~1", "/").replace("~0", "~") }

    public fun get(root: JsonElement, path: String): JsonElement? {
        var cur: JsonElement = root
        for (t in tokens(path)) {
            cur = when (cur) {
                is JsonObject -> cur[t] ?: return null
                is JsonArray -> t.toIntOrNull()?.let { cur.jsonArray.getOrNull(it) } ?: return null
                else -> return null
            }
        }
        return cur
    }

    public fun set(root: JsonElement, path: String, value: JsonElement): JsonElement = setAt(root, tokens(path), value)

    private fun setAt(node: JsonElement, ts: List<String>, value: JsonElement): JsonElement {
        if (ts.isEmpty()) return value
        val head = ts.first()
        return when {
            node is JsonArray && head.toIntOrNull() != null -> {
                val i = head.toInt()
                val list = node.toMutableList()
                while (list.size <= i) list += JsonNull
                list[i] = setAt(list[i], ts.drop(1), value)
                JsonArray(list)
            }
            else -> {
                val obj = (node as? JsonObject)?.toMutableMap() ?: mutableMapOf()
                obj[head] = setAt(obj[head] ?: JsonObject(emptyMap()), ts.drop(1), value)
                JsonObject(obj)
            }
        }
    }
}

internal fun JsonObject.str(key: String): String? = (this[key] as? JsonPrimitive)?.contentOrNull

/**
 * Data bindings: `{"@path": "/x"}` (A2UI v1.0) or `{"path": "/x"}` (v0.9) reads the
 * data model; anything else is a literal.
 */
public object Bindings {
    private val KEYS = listOf("@path", "path")

    public fun isBinding(v: JsonElement?): Boolean =
        v is JsonObject && v.size == 1 && KEYS.any { v[it] is JsonPrimitive }

    public fun path(v: JsonElement?): String? =
        if (isBinding(v)) KEYS.firstNotNullOfOrNull { (v as JsonObject).str(it) } else null

    public fun resolve(v: JsonElement?, data: JsonElement): JsonElement? =
        path(v)?.let { JsonPointer.get(data, it) } ?: v

    public fun text(v: JsonElement?, data: JsonElement): String = when (val r = resolve(v, data)) {
        null, JsonNull -> ""
        is JsonPrimitive -> r.contentOrNull ?: ""
        else -> r.toString()
    }

    public fun bool(v: JsonElement?, data: JsonElement): Boolean =
        (resolve(v, data) as? JsonPrimitive)?.booleanOrNull ?: false

    public fun number(v: JsonElement?, data: JsonElement): Double? =
        (resolve(v, data) as? JsonPrimitive)?.doubleOrNull

    /** Resolves every binding inside an action context (A2U-021). */
    public fun resolveContext(context: JsonElement?, data: JsonElement): JsonElement = when {
        context == null -> JsonObject(emptyMap())
        isBinding(context) -> resolve(context, data) ?: JsonNull
        context is JsonObject -> JsonObject(context.mapValues { resolveContext(it.value, data) })
        context is JsonArray -> JsonArray(context.map { resolveContext(it, data) })
        else -> context
    }
}

/** A user action ready to send as `a2ui.action`. */
public data class SurfaceAction(
    val surfaceId: String,
    val name: String,
    val context: JsonElement,
    val sourceComponentId: String?,
)

/** Builds the action for a button press. Answered surfaces are read-only. */
public fun Surface.actionFor(componentId: String): SurfaceAction? {
    if (answered) return null
    val c = components[componentId] ?: return null
    val event = c["action"]?.jsonObject?.get("event")?.jsonObject ?: return null
    val name = event.str("name") ?: return null
    return SurfaceAction(id, name, Bindings.resolveContext(event["context"], data), componentId)
}

/** Child ids of a container (`child` or `children`). */
public fun JsonObject.childIds(): List<String> {
    val single = (this["child"] as? JsonPrimitive)?.contentOrNull
    val many = (this["children"] as? JsonArray)?.mapNotNull { (it as? JsonPrimitive)?.contentOrNull }.orEmpty()
    return listOfNotNull(single) + many
}

/** Plain-text summary for accessibility and notifications. */
public fun Surface.summary(): String {
    val out = mutableListOf<String>()
    val seen = mutableSetOf<String>()
    fun walk(id: String) {
        if (!seen.add(id)) return
        val c = components[id] ?: return
        when (c.str("component")) {
            "Text" -> out += Bindings.text(c["text"], data)
            "CommandApproval" -> out += "$ " + Bindings.text(c["command"], data)
        }
        c.childIds().forEach(::walk)
    }
    walk("root")
    return out.filter { it.isNotBlank() }.joinToString(" · ")
}

internal fun JsonElement?.optionsList(): List<Pair<String, JsonElement>> =
    (this as? JsonArray)?.mapNotNull { o ->
        val obj = o as? JsonObject ?: return@mapNotNull null
        (obj.str("label") ?: "") to (obj["value"] ?: JsonNull)
    }.orEmpty()

internal fun JsonElement?.selectedValues(): List<JsonElement> = when (this) {
    is JsonArray -> this.toList()
    null, JsonNull -> emptyList()
    else -> listOf(this)
}

internal fun JsonObject.prim(key: String): String? = (this[key] as? JsonPrimitive)?.contentOrNull

internal fun jsonOf(v: Boolean): JsonElement = JsonPrimitive(v)

internal fun JsonElement.asPrimitiveText(): String = (this as? JsonPrimitive)?.contentOrNull ?: toString()

internal fun JsonElement?.isTruthy(): Boolean = (this as? JsonPrimitive)?.jsonPrimitive?.booleanOrNull == true
