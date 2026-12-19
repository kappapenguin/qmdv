package dev.qmdv.app

import java.util.Locale

private val SVG_DANGEROUS_ELEMENTS = setOf(
    "script",
    "foreignobject",
    "iframe",
    "object",
    "embed",
    "applet",
    "handler",
    "listener"
)

private val SVG_URL_ATTRIBUTES = setOf(
    "href",
    "src",
    "action",
    "formaction",
    "data",
    "poster"
)

private val SVG_SAFE_DATA_IMAGE_PREFIXES = listOf(
    "data:image/png;",
    "data:image/png,",
    "data:image/jpeg;",
    "data:image/jpeg,",
    "data:image/jpg;",
    "data:image/jpg,",
    "data:image/gif;",
    "data:image/gif,",
    "data:image/webp;",
    "data:image/webp,",
    "data:image/bmp;",
    "data:image/bmp,",
    "data:image/x-icon;",
    "data:image/x-icon,",
    "data:image/avif;",
    "data:image/avif,",
    "data:image/heic;",
    "data:image/heic,"
)

private class SvgSanitizeState(val svg: String) {
    val length: Int = svg.length
    val out = StringBuilder(length)
    var index = 0
    var dropTag: String? = null
    var dropDepth = 0
}

private fun isTagSeparator(ch: Char): Boolean = ch.isWhitespace() || ch == '/' || ch == '>'

private fun isAttrNameTerminator(ch: Char): Boolean =
    ch.isWhitespace() || ch == '=' || ch == '/' || ch == '>'

private fun decodeHtmlEntitiesForPolicy(input: String): String {
    if (!input.contains('&')) {
        return input
    }
    val out = StringBuilder(input.length)
    var i = 0
    while (i < input.length) {
        val ch = input[i]
        if (ch != '&') {
            out.append(ch)
            i++
            continue
        }
        val semi = input.indexOf(';', startIndex = i + 1)
        val maxEnd = minOf(input.length, i + 12)
        val end = if (semi in (i + 2)..maxEnd) semi else -1
        if (end > 0) {
            val decoded = decodeSingleHtmlEntity(input.substring(i + 1, end).lowercase(Locale.ROOT))
            if (decoded != null) {
                out.append(decoded)
                i = end + 1
                continue
            }
        }
        out.append(ch)
        i++
    }
    return out.toString()
}

private fun decodeSingleHtmlEntity(entity: String): String? = when {
    entity.startsWith("#x") ->
        entity.substring(2).toIntOrNull(16)?.takeIf { it in 1..0x10ffff }
            ?.let { String(Character.toChars(it)) }
    entity.startsWith("#") ->
        entity.substring(1).toIntOrNull(10)?.takeIf { it in 1..0x10ffff }
            ?.let { String(Character.toChars(it)) }
    entity == "colon" -> ":"
    entity == "tab" -> "\t"
    entity == "newline" -> "\n"
    entity == "amp" -> "&"
    entity == "lt" -> "<"
    entity == "gt" -> ">"
    entity == "quot" -> "\""
    entity == "apos" -> "'"
    else -> null
}

private fun normalizePolicyValue(raw: String): String {
    val decoded = decodeHtmlEntitiesForPolicy(raw)
    val out = StringBuilder(decoded.length)
    for (ch in decoded) {
        if (ch.code > 0x20 && ch.code != 0x7f) {
            out.append(ch.lowercaseChar())
        }
    }
    return out.toString()
}

private fun isSafeSvgUrl(rawValue: String): Boolean {
    val normalized = normalizePolicyValue(rawValue)
    if (normalized.isEmpty()) {
        return false
    }
    if (normalized.startsWith("#")) {
        return true
    }
    return SVG_SAFE_DATA_IMAGE_PREFIXES.any { normalized.startsWith(it) }
}

private fun isSafeSvgStyle(rawValue: String): Boolean {
    val decoded = decodeHtmlEntitiesForPolicy(rawValue)
    val compact = normalizePolicyValue(decoded)
    if (compact.contains("expression(") ||
        compact.contains("javascript:") ||
        compact.contains("vbscript:") ||
        compact.contains("@import") ||
        compact.contains("behavior:")
    ) {
        return false
    }
    val lower = decoded.lowercase(Locale.ROOT)
    var pos = 0
    while (pos < lower.length) {
        val idx = lower.indexOf("url(", startIndex = pos)
        if (idx < 0) {
            break
        }
        val close = lower.indexOf(')', startIndex = idx + 4)
        if (close < 0) {
            return false
        }
        val target = decoded.substring(idx + 4, close).trim().trim('"', '\'')
        if (!isSafeSvgUrl(target)) {
            return false
        }
        pos = close + 1
    }
    return true
}

private fun isDangerousAnimationAttr(rawValue: String): Boolean {
    val normalized = normalizePolicyValue(rawValue)
    val local = normalized.substringAfter(':')
    return local.startsWith("on") || local == "href" || local == "src" || local == "style"
}

private fun escapeSvgAttrValue(value: String): String {
    val out = StringBuilder(value.length)
    for (ch in value) {
        when (ch) {
            '"' -> out.append("&quot;")
            '<' -> out.append("&lt;")
            '>' -> out.append("&gt;")
            else -> out.append(ch)
        }
    }
    return out.toString()
}

private fun svgLocalTagName(rawName: String): String =
    rawName.substringAfter(':').lowercase(Locale.ROOT)

private fun skipSvgComment(svg: String, start: Int): Int {
    val end = svg.indexOf("-->", startIndex = start + 4)
    return if (end < 0) svg.length else end + 3
}

private fun skipSvgCdata(svg: String, start: Int): Int {
    val end = svg.indexOf("]]>", startIndex = start + 9)
    return if (end < 0) svg.length else end + 3
}

private fun skipSvgDeclaration(svg: String, start: Int): Int {
    var i = start + 2
    var bracketDepth = 0
    while (i < svg.length) {
        val ch = svg[i]
        if (ch == '[') {
            bracketDepth++
        } else if (ch == ']' && bracketDepth > 0) {
            bracketDepth--
        } else if (ch == '>' && bracketDepth == 0) {
            return i + 1
        }
        i++
    }
    return svg.length
}

private fun readSvgTagName(svg: String, start: Int): Pair<String, Int> {
    var i = start
    while (i < svg.length && !isTagSeparator(svg[i])) {
        i++
    }
    return svg.substring(start, i) to i
}

private fun findTagClose(svg: String, start: Int): Int {
    val idx = svg.indexOf('>', startIndex = start)
    return if (idx < 0) svg.length else idx + 1
}

private fun consumeProcessingInstruction(state: SvgSanitizeState, lt: Int) {
    val endIdx = state.svg.indexOf("?>", startIndex = lt + 2)
    val end = if (endIdx < 0) state.length else endIdx + 2
    if (state.dropTag == null && endIdx >= 0) {
        val targetStart = lt + 2
        var t = targetStart
        while (t < endIdx && !state.svg[t].isWhitespace()) {
            t++
        }
        val target = state.svg.substring(targetStart, t).lowercase(Locale.ROOT)
        if (target == "xml") {
            state.out.append(state.svg, lt, end)
        }
    }
    state.index = end
}

private fun consumeClosingTag(state: SvgSanitizeState, lt: Int) {
    var pos = lt + 2
    while (pos < state.length && state.svg[pos].isWhitespace()) {
        pos++
    }
    val (rawName, afterName) = readSvgTagName(state.svg, pos)
    val end = findTagClose(state.svg, afterName)
    val local = svgLocalTagName(rawName)
    if (state.dropTag != null) {
        if (local == state.dropTag) {
            state.dropDepth--
            if (state.dropDepth <= 0) {
                state.dropTag = null
                state.dropDepth = 0
            }
        }
    } else if (rawName.isNotEmpty() && local !in SVG_DANGEROUS_ELEMENTS) {
        state.out.append("</").append(rawName).append('>')
    }
    state.index = end
}

private fun skipDroppedOpeningTag(
    state: SvgSanitizeState,
    afterTagName: Int,
    localTag: String
) {
    val end = findTagClose(state.svg, afterTagName)
    if (localTag == state.dropTag) {
        var back = end - 2
        while (back >= afterTagName && state.svg[back].isWhitespace()) {
            back--
        }
        val isSelfClosing = back >= afterTagName && state.svg[back] == '/'
        if (!isSelfClosing) {
            state.dropDepth++
        }
    }
    state.index = end
}

private fun shouldDropSvgAttr(attrName: String, hasValue: Boolean, attrValue: String): Boolean {
    val attrLocal = attrName.substringAfter(':').lowercase(Locale.ROOT)
    return when {
        attrLocal.startsWith("on") -> true
        attrLocal in SVG_URL_ATTRIBUTES -> !hasValue || !isSafeSvgUrl(attrValue)
        attrLocal == "style" -> hasValue && !isSafeSvgStyle(attrValue)
        attrLocal == "attributename" -> hasValue && isDangerousAnimationAttr(attrValue)
        else -> false
    }
}

private fun readAttrValue(svg: String, start: Int): Pair<String, Int> {
    val n = svg.length
    var pos = start
    while (pos < n && svg[pos].isWhitespace()) {
        pos++
    }
    if (pos < n && (svg[pos] == '"' || svg[pos] == '\'')) {
        val quote = svg[pos]
        pos++
        val valStart = pos
        val close = svg.indexOf(quote, startIndex = valStart)
        return if (close < 0) {
            svg.substring(valStart, n) to n
        } else {
            svg.substring(valStart, close) to (close + 1)
        }
    }
    val valStart = pos
    while (pos < n && !svg[pos].isWhitespace() && svg[pos] != '>') {
        if (svg[pos] == '/' && pos + 1 < n && svg[pos + 1] == '>') {
            break
        }
        pos++
    }
    return svg.substring(valStart, pos) to pos
}

/** Parse attributes cleanly (supports `/` delimiter like `<svg/onload=...>`). */
private fun parseSanitizedAttributes(
    svg: String,
    afterTagName: Int,
    attrsOut: StringBuilder
): Pair<Int, Boolean> {
    val n = svg.length
    var pos = afterTagName
    var selfClosing = false
    while (pos < n) {
        while (pos < n && (svg[pos].isWhitespace() || svg[pos] == '/')) {
            if (svg[pos] == '/') {
                var peek = pos + 1
                while (peek < n && svg[peek].isWhitespace()) {
                    peek++
                }
                if (peek < n && svg[peek] == '>') {
                    selfClosing = true
                    pos = peek
                    break
                }
            }
            pos++
        }
        if (pos >= n) {
            break
        }
        if (svg[pos] == '>') {
            pos++
            break
        }
        val attrNameStart = pos
        while (pos < n && !isAttrNameTerminator(svg[pos])) {
            pos++
        }
        val attrName = svg.substring(attrNameStart, pos)
        if (attrName.isEmpty()) {
            pos++
            continue
        }
        while (pos < n && svg[pos].isWhitespace()) {
            pos++
        }
        var hasValue = false
        var attrValue = ""
        if (pos < n && svg[pos] == '=') {
            hasValue = true
            val (parsed, nextPos) = readAttrValue(svg, pos + 1)
            attrValue = parsed
            pos = nextPos
        }
        if (!shouldDropSvgAttr(attrName, hasValue, attrValue)) {
            attrsOut.append(' ').append(attrName)
            if (hasValue) {
                attrsOut.append("=\"").append(escapeSvgAttrValue(attrValue)).append('"')
            }
        }
    }
    return pos to selfClosing
}

private fun consumeOpeningTag(state: SvgSanitizeState, lt: Int) {
    val (rawTagName, afterTagName) = readSvgTagName(state.svg, lt + 1)
    if (rawTagName.isEmpty()) {
        if (state.dropTag == null) {
            state.out.append("&lt;")
        }
        state.index = lt + 1
        return
    }
    val localTag = svgLocalTagName(rawTagName)
    if (state.dropTag != null) {
        skipDroppedOpeningTag(state, afterTagName, localTag)
        return
    }
    val attrsOut = StringBuilder()
    val (nextPos, selfClosing) = parseSanitizedAttributes(state.svg, afterTagName, attrsOut)
    if (localTag in SVG_DANGEROUS_ELEMENTS) {
        if (!selfClosing) {
            state.dropTag = localTag
            state.dropDepth = 1
        }
    } else {
        state.out.append('<').append(rawTagName).append(attrsOut)
        if (selfClosing) {
            state.out.append("/>")
        } else {
            state.out.append('>')
        }
    }
    state.index = nextPos
}

/**
 * Strip scripts, dangerous embedded elements, inline event handlers and unsafe
 * resource references from an SVG in a single O(N) pass (zero regex
 * backtracking). Handles namespaced tags (`<svg:script>`), slash-delimited
 * attributes (`<svg/onload=...>`), unclosed `<script>`, `<foreignObject>` and
 * obfuscated `javascript:` / `data:text/html` URLs.
 */
internal fun sanitizeSvg(svg: String): String {
    val state = SvgSanitizeState(svg)
    while (state.index < state.length) {
        val lt = svg.indexOf('<', startIndex = state.index)
        if (lt < 0) {
            if (state.dropTag == null) {
                state.out.append(svg, state.index, state.length)
            }
            break
        }
        if (state.dropTag == null && lt > state.index) {
            state.out.append(svg, state.index, lt)
        }
        if (lt + 1 >= state.length) {
            if (state.dropTag == null) {
                state.out.append("&lt;")
            }
            break
        }
        when {
            svg.startsWith("<!--", lt) -> state.index = skipSvgComment(svg, lt)
            svg.startsWith("<![CDATA[", lt) -> {
                val end = skipSvgCdata(svg, lt)
                if (state.dropTag == null) {
                    state.out.append(svg, lt, end)
                }
                state.index = end
            }
            svg[lt + 1] == '!' -> state.index = skipSvgDeclaration(svg, lt)
            svg[lt + 1] == '?' -> consumeProcessingInstruction(state, lt)
            svg[lt + 1] == '/' -> consumeClosingTag(state, lt)
            else -> consumeOpeningTag(state, lt)
        }
    }
    return state.out.toString()
}
