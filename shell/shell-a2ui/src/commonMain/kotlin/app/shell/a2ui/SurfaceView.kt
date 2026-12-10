package app.shell.a2ui

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.sizeIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Button
import androidx.compose.material3.Card
import androidx.compose.material3.Checkbox
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.RadioButton
import androidx.compose.material3.Slider
import androidx.compose.material3.Tab
import androidx.compose.material3.TabRow
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive

/** Minimum touch target (section 5.3). */
private val MinTarget = 48.dp

/**
 * Renders one surface natively (A2U-010, A2U-011). Inputs write to the local
 * data model through [onData]; only [onAction] reaches the agent (A2U-021).
 */
@Composable
public fun SurfaceView(
    surface: Surface,
    onData: (path: String, value: JsonElement) -> Unit,
    onAction: (SurfaceAction) -> Unit,
    modifier: Modifier = Modifier,
    onOpenFile: (path: String, line: Int?) -> Unit = { _, _ -> },
) {
    Column(
        modifier.testTag("surface-${surface.id}").semantics { contentDescription = surface.summary() },
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        if (surface.ready) {
            Node("root", surface, onData, onAction, onOpenFile, mutableSetOf())
        }
        if (surface.rejected.isNotEmpty()) {
            Text(
                "Not shown: ${surface.rejected.joinToString()} (not in an advertised catalog)",
                style = MaterialTheme.typography.labelSmall,
                color = MaterialTheme.colorScheme.error,
            )
        }
        if (surface.answered) {
            Text("Answered", style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.outline)
        }
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun Node(
    id: String,
    s: Surface,
    onData: (String, JsonElement) -> Unit,
    onAction: (SurfaceAction) -> Unit,
    onOpenFile: (String, Int?) -> Unit,
    visiting: MutableSet<String>,
) {
    val c = s.components[id] ?: return
    if (!visiting.add(id)) return // cycles are ignored, not looped
    val data = s.data
    val enabled = !s.answered
    val children = c.childIds()
    val kids: @Composable () -> Unit = { children.forEach { Node(it, s, onData, onAction, onOpenFile, visiting) } }
    when (c.prim("component")) {
        "Text" -> {
            val style = when (c.prim("variant")) {
                "h1" -> MaterialTheme.typography.headlineMedium
                "h2" -> MaterialTheme.typography.titleLarge
                "h3", "h4" -> MaterialTheme.typography.titleMedium
                "h5", "caption" -> MaterialTheme.typography.labelMedium
                else -> MaterialTheme.typography.bodyMedium
            }
            Text(Bindings.text(c["text"], data), style = style)
        }
        // Rows wrap rather than squeeze, so large text never breaks a label (UI-021).
        "Row" -> FlowRow(
            Modifier.fillMaxWidth(),
            horizontalArrangement = when (c.prim("justify")) {
                "end" -> Arrangement.spacedBy(8.dp, Alignment.End)
                "center" -> Arrangement.spacedBy(8.dp, Alignment.CenterHorizontally)
                "spaceBetween" -> Arrangement.SpaceBetween
                else -> Arrangement.spacedBy(8.dp)
            },
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) { kids() }
        "Column", "List" -> Column(verticalArrangement = Arrangement.spacedBy(8.dp)) { kids() }
        "Card" -> Card(Modifier.fillMaxWidth()) { Column(Modifier.padding(12.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) { kids() } }
        "Divider" -> HorizontalDivider()
        "Modal" -> Card(Modifier.fillMaxWidth().border(1.dp, MaterialTheme.colorScheme.outline, RoundedCornerShape(12.dp))) {
            Column(Modifier.padding(12.dp)) { kids() }
        }
        "Tabs" -> {
            val tabs = (c["tabs"] as? JsonArray)?.mapNotNull { it as? JsonObject }.orEmpty()
            var selected by remember(id) { mutableIntStateOf(0) }
            Column {
                TabRow(selectedTabIndex = selected.coerceIn(0, (tabs.size - 1).coerceAtLeast(0))) {
                    tabs.forEachIndexed { i, t -> Tab(selected = i == selected, onClick = { selected = i }, text = { Text(Bindings.text(t["title"], data)) }) }
                }
                tabs.getOrNull(selected)?.prim("child")?.let { Node(it, s, onData, onAction, onOpenFile, visiting) }
            }
        }
        "Button" -> {
            val label = children.firstOrNull()?.let { s.components[it] }?.let { Bindings.text(it["text"], data) } ?: c.prim("label") ?: ""
            val click = { s.actionFor(id)?.let(onAction); Unit }
            val m = Modifier.sizeIn(minHeight = MinTarget).testTag("action-$id")
            if (c.prim("variant") == "primary") {
                Button(onClick = click, enabled = enabled, modifier = m) { Text(label, softWrap = false) }
            } else {
                OutlinedButton(onClick = click, enabled = enabled, modifier = m) { Text(label, softWrap = false) }
            }
        }
        "CheckBox" -> {
            val path = Bindings.path(c["value"])
            val checked = Bindings.bool(c["value"], data)
            Row(
                Modifier.sizeIn(minHeight = MinTarget).toggleable(checked, enabled, Role.Checkbox) { v -> path?.let { onData(it, JsonPrimitive(v)) } },
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Checkbox(checked = checked, onCheckedChange = null, enabled = enabled)
                Text(Bindings.text(c["label"], data))
            }
        }
        "TextField", "DateTimeInput", "SymbolPicker", "FilePicker" -> {
            val path = Bindings.path(c["value"])
            OutlinedTextField(
                value = Bindings.text(c["value"], data),
                onValueChange = { v -> path?.let { onData(it, JsonPrimitive(v)) } },
                label = { Text(Bindings.text(c["label"], data).ifEmpty { c.prim("component") ?: "" }) },
                enabled = enabled,
                singleLine = c.prim("variant") != "longText",
                modifier = Modifier.fillMaxWidth().testTag("input-$id"),
            )
        }
        "ChoicePicker" -> {
            val path = Bindings.path(c["value"])
            val multiple = c.prim("variant") == "multipleSelection"
            val selected = Bindings.resolve(c["value"], data).selectedValues()
            Column {
                c["options"].optionsList().forEachIndexed { i, (label, value) ->
                    val isOn = value in selected
                    Row(
                        Modifier.fillMaxWidth().sizeIn(minHeight = MinTarget).testTag("option-$id-$i")
                            .selectable(isOn, enabled, if (multiple) Role.Checkbox else Role.RadioButton) {
                                val next = when {
                                    !multiple -> listOf(value)
                                    isOn -> selected - value
                                    else -> selected + value
                                }
                                path?.let { onData(it, JsonArray(next)) }
                            },
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        if (multiple) Checkbox(isOn, null, enabled = enabled) else RadioButton(isOn, null, enabled = enabled)
                        Text(label)
                    }
                }
            }
        }
        "Slider" -> {
            val path = Bindings.path(c["value"])
            val min = (c["min"] as? JsonPrimitive)?.content?.toFloatOrNull() ?: 0f
            val max = (c["max"] as? JsonPrimitive)?.content?.toFloatOrNull() ?: 100f
            Slider(
                value = (Bindings.number(c["value"], data)?.toFloat() ?: min).coerceIn(min, max),
                onValueChange = { v -> path?.let { onData(it, JsonPrimitive(v)) } },
                valueRange = min..max,
                enabled = enabled,
            )
        }
        "Image", "Icon", "Video", "AudioPlayer" -> {
            // Media is described, not fetched: no network without a user gesture (A2U-023).
            val what = Bindings.text(c["url"] ?: c["name"], data)
            Text("[${c.prim("component")}: $what]", style = MaterialTheme.typography.labelMedium)
        }
        "CodeSnippet" -> Code(Bindings.text(c["code"], data))
        "CommandApproval" -> Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
            val risk = Bindings.text(c["risk"], data)
            Text(
                "Run this command? Risk: $risk",
                style = MaterialTheme.typography.titleSmall,
                color = if (risk == "destructive") MaterialTheme.colorScheme.error else Color.Unspecified,
            )
            Code("$ " + Bindings.text(c["command"], data))
            Text("in " + Bindings.text(c["cwd"], data), style = MaterialTheme.typography.labelMedium)
            Bindings.text(c["reason"], data).takeIf { it.isNotBlank() }?.let { Text(it, style = MaterialTheme.typography.bodySmall) }
        }
        "DiffHunk" -> Column {
            Text(Bindings.text(c["path"], data), style = MaterialTheme.typography.labelLarge)
            Code(Bindings.text(c["diff"], data), diff = true)
        }
        "FileRef" -> {
            val path = Bindings.text(c["path"], data)
            val line = Bindings.number(c["line"], data)?.toInt()
            TextButton(onClick = { onOpenFile(path, line) }, modifier = Modifier.sizeIn(minHeight = MinTarget)) {
                Text(if (line != null) "$path:$line" else path)
            }
        }
        "TestResult" -> {
            val passed = Bindings.bool(c["passed"], data)
            Text(
                (if (passed) "PASS " else "FAIL ") + Bindings.text(c["name"], data),
                color = if (passed) Color(0xFF2E7D32) else MaterialTheme.colorScheme.error,
                fontWeight = FontWeight.Medium,
            )
            Bindings.text(c["output"], data).takeIf { it.isNotBlank() }?.let { Code(it) }
        }
        else -> Unit
    }
    visiting.remove(id)
}

@Composable
private fun Code(text: String, diff: Boolean = false) {
    Box(
        Modifier.fillMaxWidth().background(MaterialTheme.colorScheme.surfaceVariant, RoundedCornerShape(6.dp)).padding(8.dp)
            .horizontalScroll(rememberScrollState()),
    ) {
        Column {
            text.lines().forEach { line ->
                val color = when {
                    !diff -> Color.Unspecified
                    line.startsWith("+") -> Color(0xFF2E7D32)
                    line.startsWith("-") -> MaterialTheme.colorScheme.error
                    else -> Color.Unspecified
                }
                Text(line, fontFamily = FontFamily.Monospace, style = MaterialTheme.typography.bodySmall, color = color, softWrap = false)
            }
        }
    }
}
