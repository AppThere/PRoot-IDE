package app.shell.editor

/** Token classes the theme colors. Tree-sitter highlighting comes from the Core later (section 4.2). */
public enum class TokenKind { Keyword, String, Comment, Number, Plain }

public data class Token(val start: Int, val end: Int, val kind: TokenKind)

/** A small lexical highlighter, good enough until Core-side tree-sitter spans arrive. */
public object Highlighter {
    private val keywords: Map<String, Set<String>> = mapOf(
        "rs" to setOf("fn", "let", "mut", "pub", "struct", "enum", "impl", "trait", "use", "mod", "match", "if", "else", "for", "while", "loop", "return", "async", "await", "move", "where", "self", "Self", "const", "static", "crate", "super", "as", "in", "type", "dyn", "ref", "true", "false"),
        "kt" to setOf("fun", "val", "var", "class", "object", "interface", "data", "sealed", "enum", "when", "if", "else", "for", "while", "return", "import", "package", "private", "public", "internal", "override", "suspend", "null", "true", "false", "is", "in", "as", "this"),
        "py" to setOf("def", "class", "import", "from", "return", "if", "elif", "else", "for", "while", "with", "as", "in", "is", "not", "and", "or", "None", "True", "False", "lambda", "async", "await", "yield", "try", "except", "finally", "raise"),
        "js" to setOf("function", "const", "let", "var", "class", "return", "if", "else", "for", "while", "import", "export", "from", "async", "await", "new", "this", "null", "undefined", "true", "false", "typeof", "interface", "type"),
        "go" to setOf("func", "package", "import", "var", "const", "type", "struct", "interface", "return", "if", "else", "for", "range", "go", "defer", "chan", "map", "nil", "true", "false"),
    )
    private val aliases = mapOf("kts" to "kt", "ts" to "js", "tsx" to "js", "jsx" to "js", "mjs" to "js")

    public fun languageOf(path: String): String? {
        val ext = path.substringAfterLast('.', "").lowercase()
        val lang = aliases[ext] ?: ext
        return lang.takeIf { it in keywords }
    }

    private fun lineComment(lang: String): String = if (lang == "py") "#" else "//"

    /** Tokens for one line; block comments are not tracked across lines. */
    public fun line(text: String, lang: String?): List<Token> {
        if (lang == null) return emptyList()
        val kw = keywords.getValue(lang)
        val comment = lineComment(lang)
        val out = mutableListOf<Token>()
        var i = 0
        while (i < text.length) {
            val c = text[i]
            when {
                text.startsWith(comment, i) -> {
                    out += Token(i, text.length, TokenKind.Comment)
                    return out
                }
                c == '"' || c == '\'' || c == '`' -> {
                    var j = i + 1
                    while (j < text.length && text[j] != c) j += if (text[j] == '\\') 2 else 1
                    val end = minOf(j + 1, text.length)
                    out += Token(i, end, TokenKind.String)
                    i = end
                }
                c.isDigit() -> {
                    var j = i
                    while (j < text.length && (text[j].isLetterOrDigit() || text[j] == '.' || text[j] == '_')) j++
                    out += Token(i, j, TokenKind.Number)
                    i = j
                }
                c.isLetter() || c == '_' -> {
                    var j = i
                    while (j < text.length && (text[j].isLetterOrDigit() || text[j] == '_')) j++
                    if (text.substring(i, j) in kw) out += Token(i, j, TokenKind.Keyword)
                    i = j
                }
                else -> i++
            }
        }
        return out
    }
}

/** Files above this many lines open in the virtualized read-only view (EDT-006). */
public const val LARGE_DOCUMENT_LINES: Int = 20_000
