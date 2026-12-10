package app.shell.editor

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertNull

class HighlighterTest {
    @Test
    fun tokens_for_a_rust_line() {
        val line = """let n = 42; // "not a string""""
        val kinds = Highlighter.line(line, "rs").map { line.substring(it.start, it.end) to it.kind }
        assertEquals(
            listOf("let" to TokenKind.Keyword, "42" to TokenKind.Number, """// "not a string"""" to TokenKind.Comment),
            kinds,
        )
    }

    @Test
    fun strings_with_escapes_and_unterminated_strings() {
        val t = Highlighter.line("""val s = "a\"b" + "open""", "kt")
        assertEquals(listOf(TokenKind.Keyword, TokenKind.String, TokenKind.String), t.map { it.kind })
        assertEquals(""""a\"b"""".length, t[1].end - t[1].start)
    }

    @Test
    fun language_detection() {
        assertEquals("kt", Highlighter.languageOf("build.gradle.kts"))
        assertEquals("js", Highlighter.languageOf("App.tsx"))
        assertNull(Highlighter.languageOf("README"))
        assertEquals(emptyList(), Highlighter.line("anything", null))
    }
}
