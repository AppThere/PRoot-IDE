package app.shell.editor

import androidx.compose.foundation.background
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.input.OffsetMapping
import androidx.compose.ui.text.input.TextFieldValue
import androidx.compose.ui.text.input.TransformedText
import androidx.compose.ui.text.input.VisualTransformation
import androidx.compose.ui.unit.dp

/** Colors for [TokenKind]s; the Shell maps its design tokens onto this. */
public data class EditorColors(
    val text: Color,
    val gutter: Color,
    val background: Color,
    val keyword: Color,
    val string: Color,
    val comment: Color,
    val number: Color,
)

@Composable
public fun defaultEditorColors(): EditorColors {
    val cs = MaterialTheme.colorScheme
    return EditorColors(cs.onSurface, cs.outline, cs.surface, cs.primary, cs.tertiary, cs.outline, cs.secondary)
}

public fun highlight(text: String, lang: String?, colors: EditorColors): AnnotatedString = buildAnnotatedString {
    append(text)
    if (lang == null) return@buildAnnotatedString
    var offset = 0
    for (line in text.split('\n')) {
        for (t in Highlighter.line(line, lang)) {
            val style = when (t.kind) {
                TokenKind.Keyword -> SpanStyle(color = colors.keyword)
                TokenKind.String -> SpanStyle(color = colors.string)
                TokenKind.Comment -> SpanStyle(color = colors.comment, fontStyle = FontStyle.Italic)
                TokenKind.Number -> SpanStyle(color = colors.number)
                TokenKind.Plain -> null
            }
            style?.let { addStyle(it, offset + t.start, offset + t.end) }
        }
        offset += line.length + 1
    }
}

private class HighlightTransformation(val lang: String?, val colors: EditorColors) : VisualTransformation {
    override fun filter(text: AnnotatedString): TransformedText =
        TransformedText(highlight(text.text, lang, colors), OffsetMapping.Identity)
}

/**
 * The editor. Files up to [LARGE_DOCUMENT_LINES] lines are editable; larger or
 * read-only files use a virtualized line list so opening them stays fast.
 */
@Composable
public fun CodeEditor(
    path: String,
    value: TextFieldValue,
    onValueChange: (TextFieldValue) -> Unit,
    modifier: Modifier = Modifier,
    readOnly: Boolean = false,
    colors: EditorColors = defaultEditorColors(),
) {
    val lang = remember(path) { Highlighter.languageOf(path) }
    val lines = remember(value.text) { value.text.count { it == '\n' } + 1 }
    val mono = TextStyle(fontFamily = FontFamily.Monospace, fontSize = MaterialTheme.typography.bodyMedium.fontSize, color = colors.text)
    if (readOnly || lines > LARGE_DOCUMENT_LINES) {
        val split = remember(value.text) { value.text.split('\n') }
        val state = rememberLazyListState()
        LazyColumn(modifier.fillMaxSize().background(colors.background).testTag("editor-virtual"), state = state) {
            itemsIndexed(split) { i, line ->
                Row {
                    Text((i + 1).toString(), Modifier.width(56.dp).padding(end = 8.dp), style = mono.copy(color = colors.gutter))
                    Text(highlight(line, lang, colors), style = mono, softWrap = false)
                }
            }
        }
        return
    }
    Row(modifier.fillMaxSize().background(colors.background).verticalScroll(rememberScrollState())) {
        Text(
            (1..lines).joinToString("\n"),
            Modifier.width(56.dp).padding(end = 8.dp),
            style = mono.copy(color = colors.gutter),
        )
        Box(Modifier.fillMaxWidth().horizontalScroll(rememberScrollState())) {
            BasicTextField(
                value = value,
                onValueChange = onValueChange,
                textStyle = mono,
                cursorBrush = SolidColor(colors.text),
                visualTransformation = remember(lang, colors) { HighlightTransformation(lang, colors) },
                modifier = Modifier.testTag("editor-text"),
            )
        }
    }
}
