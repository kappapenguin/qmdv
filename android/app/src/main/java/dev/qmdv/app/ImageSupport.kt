package dev.qmdv.app

import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.ImageDecoder
import android.net.Uri
import android.os.Build
import org.json.JSONObject
import java.io.ByteArrayInputStream
import java.io.ByteArrayOutputStream
import java.io.IOException
import java.io.InputStream
import java.io.SequenceInputStream
import java.nio.ByteBuffer
import java.util.Locale
import kotlin.math.roundToInt

/** Upper bounds that keep hostile / gigantic images from OOMing the WebView. */
internal const val MAX_IMAGE_BYTES = 32L * 1024 * 1024

/**
 * 16 MP (~64 MB RGBA) is the safe mobile WebView decode budget; higher values
 * risk OOM on low-memory devices.
 */
internal const val MAX_IMAGE_PIXELS = 16_000_000L
internal const val MAX_IMAGE_EDGE = 16_384

/**
 * Cumulative decoded-pixel ceiling across all resolved local Markdown images on
 * one page (~48 MP = ~192 MB RGBA worst-case, further cushioned by
 * `loading="lazy" decoding="async"`). Images past this budget stay as styled
 * placeholders so a page with many large photos cannot OOM the WebView.
 */
internal const val MAX_PAGE_IMAGE_PIXELS = 48_000_000L

/** Conservative fallback pixel cost when an image's dimensions could not be read. */
internal const val DEFAULT_UNKNOWN_IMAGE_PIXELS = 1_000_000L

/** Tracks cumulative decoded pixels across a single Markdown page render. */
internal class PageImagePixelBudget(
    private val maxPixels: Long = MAX_PAGE_IMAGE_PIXELS
) {
    private var usedPixels: Long = 0L

    /**
     * Reserve the pixel cost for an image of size [width] x [height]. Returns
     * `true` if within [maxPixels], or `false` without mutating the budget when
     * adding it would exceed the ceiling.
     */
    fun tryConsume(width: Int?, height: Int?): Boolean {
        val cost = if (width != null && height != null && width > 0 && height > 0) {
            width.toLong() * height.toLong()
        } else {
            DEFAULT_UNKNOWN_IMAGE_PIXELS
        }
        if (cost > maxPixels || usedPixels > maxPixels - cost) {
            return false
        }
        usedPixels += cost
        return true
    }
}

/**
 * Reject oversized or pixel-bomb images before they are registered with
 * [LocalMediaStore] or opened in the standalone image viewer. Returns a
 * human-readable reason, or `null` when the image is within the limits.
 */
internal fun imageLimitError(sizeBytes: Long, width: Int?, height: Int?): String? {
    if (sizeBytes > MAX_IMAGE_BYTES) {
        return "画像ファイルが大きすぎます（上限 ${formatByteSize(MAX_IMAGE_BYTES)}）"
    }
    val w = width ?: 0
    val h = height ?: 0
    if (w > MAX_IMAGE_EDGE || h > MAX_IMAGE_EDGE) {
        return "画像の解像度が大きすぎます（上限 ${MAX_IMAGE_EDGE}px）"
    }
    if (w > 0 && h > 0 && w.toLong() * h.toLong() > MAX_IMAGE_PIXELS) {
        return "画像の画素数が多すぎます（上限 $MAX_IMAGE_PIXELS）"
    }
    return null
}

/** Image formats the Android WebView can display directly without transcoding. */
internal val WEBVIEW_NATIVE_IMAGE_MIMES = setOf(
    "image/png",
    "image/jpeg",
    "image/webp",
    "image/gif",
    "image/svg+xml",
    "image/bmp",
    "image/x-bmp",
    "image/x-ms-bmp",
    "image/x-icon",
    "image/vnd.microsoft.icon",
    "image/avif",
    "image/apng"
)

/** Formats WebView cannot display directly and that are transcoded to PNG. */
internal val TRANSCODED_IMAGE_MIMES = setOf(
    "image/tiff",
    "image/heic",
    "image/heif",
    "image/heic-sequence",
    "image/heif-sequence",
    "image/x-adobe-dng",
    "image/jxl"
)

/** Canonical MIME types for the image formats qmdv can display. */
internal val SUPPORTED_IMAGE_MIMES: Set<String> =
    WEBVIEW_NATIVE_IMAGE_MIMES + TRANSCODED_IMAGE_MIMES

internal val IMAGE_MIME_BY_EXTENSION = mapOf(
    "png" to "image/png",
    "jpg" to "image/jpeg",
    "jpeg" to "image/jpeg",
    "jfif" to "image/jpeg",
    "webp" to "image/webp",
    "gif" to "image/gif",
    "svg" to "image/svg+xml",
    "bmp" to "image/bmp",
    "ico" to "image/x-icon",
    "avif" to "image/avif",
    "apng" to "image/apng",
    "tif" to "image/tiff",
    "tiff" to "image/tiff",
    "heic" to "image/heic",
    "heif" to "image/heif",
    "dng" to "image/x-adobe-dng",
    "jxl" to "image/jxl"
)

/** Supported image MIME type for [name] by extension, or `null`. */
internal fun imageMimeForName(name: String): String? {
    val dot = name.lastIndexOf('.')
    if (dot <= 0 || dot == name.lastIndex) {
        return null
    }
    return IMAGE_MIME_BY_EXTENSION[name.substring(dot + 1).lowercase(Locale.ROOT)]
}

/** Whether [name] has a supported image extension. */
internal fun isImageName(name: String): Boolean = imageMimeForName(name) != null

/**
 * Normalise a provider MIME string, accepting every supported image type plus
 * unknown `image/<subtype>` values (which are decoded and transcoded to PNG).
 */
internal fun normalizeImageMime(raw: String?): String? {
    val mime = raw?.substringBefore(';')?.trim()?.lowercase(Locale.ROOT)
    if (mime.isNullOrEmpty()) {
        return null
    }
    val canonical = if (mime == "image/jpg") "image/jpeg" else mime
    if (canonical in SUPPORTED_IMAGE_MIMES) {
        return canonical
    }
    if (canonical.startsWith("image/") &&
        canonical.length > "image/".length &&
        canonical.all { ch ->
            ch in 'a'..'z' || ch in '0'..'9' || ch == '/' || ch == '.' || ch == '+' || ch == '-' || ch == '_'
        }
    ) {
        return canonical
    }
    return null
}

/** Whether [mime] is a WebView-native image format that streams unchanged. */
internal fun isWebViewNativeImageMime(mime: String): Boolean {
    val canonical = normalizeImageMime(mime) ?: return false
    return canonical in WEBVIEW_NATIVE_IMAGE_MIMES
}

private fun isAllowedImageDimensions(width: Int, height: Int): Boolean =
    width > 0 && height > 0 &&
        width <= MAX_IMAGE_EDGE && height <= MAX_IMAGE_EDGE &&
        width.toLong() * height.toLong() <= MAX_IMAGE_PIXELS

/**
 * Measure an image without decoding it into a full bitmap. SVG uses the
 * header width/height/viewBox; every other format (including TIFF/HEIC and
 * unknown `image/<subtype>`) falls back to
 * [BitmapFactory.Options.inJustDecodeBounds], which is safe and returns
 * `null to null` when the platform cannot parse it.
 */
internal fun decodeImageDimensions(
    mime: String?,
    openStream: () -> InputStream?
): Pair<Int?, Int?> {
    val normalized = normalizeImageMime(mime)
    if (normalized == "image/svg+xml") {
        val header = runCatching {
            openStream()?.use { input -> readSvgHeader(input) }
        }.getOrNull().orEmpty()
        return parseSvgDimensions(header)
    }
    val bounds: Pair<Int?, Int?>? = runCatching {
        val stream = openStream()
        if (stream == null) {
            null
        } else {
            stream.use { input ->
                // Sniff a small header prefix first so non-image/corrupt
                // payloads cannot be "measured" by lenient platform decoders.
                val prefix = ByteArray(64)
                var prefixLen = 0
                while (prefixLen < prefix.size) {
                    val read = input.read(prefix, prefixLen, prefix.size - prefixLen)
                    if (read <= 0) {
                        break
                    }
                    prefixLen += read
                }
                val headerBytes = if (prefixLen == prefix.size) {
                    prefix
                } else {
                    prefix.copyOf(prefixLen)
                }
                if (!hasDecodableImageMagic(headerBytes)) {
                    return@use null
                }
                val combined = SequenceInputStream(
                    ByteArrayInputStream(headerBytes),
                    input
                )
                val options = BitmapFactory.Options().apply { inJustDecodeBounds = true }
                BitmapFactory.decodeStream(combined, null, options)
                if (options.outWidth > 0 && options.outHeight > 0) {
                    options.outWidth to options.outHeight
                } else {
                    null
                }
            }
        }
    }.getOrNull()
    return bounds ?: (null to null)
}

/** Byte-array convenience wrapper around [decodeImageDimensions]. */
internal fun decodeImageDimensions(
    bytes: ByteArray,
    mime: String? = null
): Pair<Int?, Int?> = decodeImageDimensions(mime) { ByteArrayInputStream(bytes) }

/** Read at most [limit] bytes from [openStream], returning `null` on failure. */
internal fun readBoundedImageBytes(
    openStream: () -> InputStream?,
    limit: Long = MAX_IMAGE_BYTES
): ByteArray? = runCatching {
    openStream()?.use { input ->
        BoundedInputStream(input, limit).use { it.readBytes() }
    }
}.getOrNull()

/** Decode [bytes] on API 28+ via [ImageDecoder], enforcing edge/pixel limits on header. */
private fun decodeWithImageDecoder(bytes: ByteArray): Bitmap? {
    if (Build.VERSION.SDK_INT < Build.VERSION_CODES.P) {
        return null
    }
    val source = ImageDecoder.createSource(ByteBuffer.wrap(bytes))
    return ImageDecoder.decodeBitmap(source) { decoder, info, _ ->
        if (!isAllowedImageDimensions(info.size.width, info.size.height)) {
            throw IOException("image exceeds decode limits")
        }
        decoder.allocator = ImageDecoder.ALLOCATOR_SOFTWARE
    }
}

/** Pre-API-28 (and fallback) decode using [BitmapFactory] with bounds pre-check. */
private fun decodeWithBitmapFactory(bytes: ByteArray): Bitmap? {
    val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
    BitmapFactory.decodeByteArray(bytes, 0, bytes.size, bounds)
    if (!isAllowedImageDimensions(bounds.outWidth, bounds.outHeight)) {
        return null
    }
    val options = BitmapFactory.Options().apply {
        inScaled = false
        inPreferredConfig = Bitmap.Config.ARGB_8888
    }
    return BitmapFactory.decodeByteArray(bytes, 0, bytes.size, options)
}

private fun isJpegXlMagic(bytes: ByteArray): Boolean {
    if (bytes.size >= 2 &&
        bytes[0] == 0xff.toByte() && bytes[1] == 0x0a.toByte()
    ) {
        return true
    }
    val container = intArrayOf(
        0x00, 0x00, 0x00, 0x0c, 0x4a, 0x58, 0x4c, 0x20, 0x0d, 0x0a, 0x87, 0x0a
    )
    if (bytes.size < container.size) {
        return false
    }
    for (index in container.indices) {
        if ((bytes[index].toInt() and 0xff) != container[index]) {
            return false
        }
    }
    return true
}

/** Recognise image magic for formats that can be transcoded locally. */
private fun hasDecodableImageMagic(headerBytes: ByteArray): Boolean =
    sniffImageMime(headerBytes) != null || isJpegXlMagic(headerBytes)

/** Decode image bytes into a software bitmap within the edge/pixel limits. */
internal fun decodeImageBitmap(bytes: ByteArray): Bitmap? {
    if (bytes.isEmpty() || bytes.size.toLong() > MAX_IMAGE_BYTES) {
        return null
    }
    val sniffed = sniffImageMime(bytes)
    if (sniffed == "image/svg+xml") {
        return null
    }
    if (sniffed == null && !isJpegXlMagic(bytes)) {
        return null
    }
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
        return runCatching { decodeWithImageDecoder(bytes) }.getOrNull()
    }
    return runCatching { decodeWithBitmapFactory(bytes) }.getOrNull()
}

/** Compress [bitmap] as a lossless PNG, returning `null` if compression fails. */
internal fun encodeImageAsPng(bitmap: Bitmap): ByteArray? = runCatching {
    val output = ByteArrayOutputStream()
    if (bitmap.compress(Bitmap.CompressFormat.PNG, 100, output)) {
        output.toByteArray()
    } else {
        null
    }
}.getOrNull()

/**
 * Transcode WebView-unsupported image bytes (TIFF / HEIC / unknown
 * `image/<subtype>`) into PNG. Returns `null` on corrupt input, unsupported
 * codec or files above [MAX_IMAGE_BYTES] — callers respond 415/404 instead of
 * crashing.
 */
internal fun transcodeImageToPng(bytes: ByteArray): ByteArray? {
    if (bytes.isEmpty() || bytes.size.toLong() > MAX_IMAGE_BYTES) {
        return null
    }
    val bitmap = decodeImageBitmap(bytes) ?: return null
    return try {
        encodeImageAsPng(bitmap)
    } finally {
        runCatching { bitmap.recycle() }
    }
}

/** Human-readable byte count using binary units (e.g. `1.5 MB`). */
internal fun formatByteSize(bytes: Long): String {
    if (bytes < 0L) {
        return "0 B"
    }
    if (bytes < 1024L) {
        return "$bytes B"
    }
    val units = arrayOf("KB", "MB", "GB", "TB")
    var value = bytes.toDouble() / 1024.0
    var unit = 0
    while (value >= 1024.0 && unit < units.lastIndex) {
        value /= 1024.0
        unit++
    }
    val formatted = if (value >= 100.0) {
        String.format(Locale.ROOT, "%.0f", value)
    } else {
        String.format(Locale.ROOT, "%.1f", value)
    }
    return "$formatted ${units[unit]}"
}

/** Footer metadata: `W × H · size` (dimensions and size are optional). */
internal fun formatImageMeta(sizeBytes: Long, width: Int?, height: Int?): String {
    val parts = ArrayList<String>(2)
    if (width != null && height != null && width > 0 && height > 0) {
        parts.add("$width × $height")
    }
    if (sizeBytes >= 0L) {
        parts.add(formatByteSize(sizeBytes))
    }
    return parts.joinToString("  ·  ")
}

/**
 * Bounded token -> permitted content URI map backing `local-media` requests.
 *
 * The WebView only ever sees opaque tokens; `LocalMediaStore` never exposes a
 * `content://` URI to page scripts. Same `(uri, mimeType)` reuses its token so
 * cached pages stay valid, and the LRU cap bounds memory on long sessions.
 */
class LocalMediaStore(private val maxEntries: Int = DEFAULT_MAX_ENTRIES) {

    data class Entry(val uri: Uri, val mimeType: String)

    private val limit = maxEntries.coerceAtLeast(1)
    private val entries = LinkedHashMap<String, Entry>(16, 0.75f, true)
    /** Tokens referenced by cached/open tab HTML; LRU eviction must keep them. */
    private val pinned = HashSet<String>()
    /**
     * Tokens referenced by in-flight background renders, with reference
     * counts. They must survive LRU churn until the result is cached (or
     * discarded) on the UI thread.
     */
    private val reserved = HashMap<String, Int>()
    private var sequence = 0L

    /**
     * Register [uri] / [mimeType] and return its opaque token. Existing pairs
     * reuse their token so cached pages stay valid. With [reserve] the token is
     * atomically protected from LRU eviction until [release] is called (the
     * single-threaded background render can otherwise evict its own earlier
     * tokens when cached pages already fill the store).
     */
    @Synchronized
    fun register(uri: Uri, mimeType: String, reserve: Boolean = false): String {
        for ((token, entry) in entries) {
            if (entry.uri == uri && entry.mimeType == mimeType) {
                entries[token] = entry
                if (reserve) {
                    reserved[token] = (reserved[token] ?: 0) + 1
                }
                return token
            }
        }
        val token = "m${++sequence}"
        entries[token] = Entry(uri, mimeType)
        if (reserve) {
            reserved[token] = (reserved[token] ?: 0) + 1
        }
        evictOverflow(keepToken = token)
        return token
    }

    /** Release in-flight render reservations (one per [register] with reserve). */
    @Synchronized
    fun release(tokens: Collection<String>) {
        if (tokens.isEmpty()) {
            return
        }
        for (token in tokens) {
            val count = reserved[token] ?: continue
            if (count <= 1) {
                reserved.remove(token)
            } else {
                reserved[token] = count - 1
            }
        }
        evictOverflow()
    }

    @Synchronized
    fun get(token: String): Entry? = entries[token]

    /**
     * Pin the tokens referenced by cached/open tab HTML. Pinned entries are
     * skipped by LRU eviction so a cached page never loses its images; when
     * every slot is pinned the store may briefly exceed [limit] until tabs
     * unpin or are trimmed.
     */
    @Synchronized
    fun setPinned(tokens: Set<String>) {
        pinned.clear()
        pinned.addAll(tokens)
        evictOverflow()
    }

    @Synchronized
    fun clear() {
        entries.clear()
        pinned.clear()
        reserved.clear()
    }

    private fun evictOverflow(keepToken: String? = null) {
        if (entries.size <= limit) {
            return
        }
        val iterator = entries.entries.iterator()
        while (entries.size > limit && iterator.hasNext()) {
            val key = iterator.next().key
            if (key == keepToken || key in pinned || key in reserved) {
                continue
            }
            iterator.remove()
        }
    }

    @Synchronized
    fun size(): Int = entries.size

    companion object {
        const val DEFAULT_MAX_ENTRIES = 256
    }
}

/**
 * Normalise a relative Markdown image path on top of [baseSegments] (path of
 * the document's folder relative to the SAF tree root). Returns the target
 * path segments or `null` for absolute paths, URI schemes, or escapes above
 * the tree root.
 */
internal fun resolveRelativePath(baseSegments: List<String>, relative: String): List<String>? {
    val raw = relative.trim()
    if (raw.isEmpty() || raw.startsWith("/") || raw.startsWith("\\") || raw.startsWith("~")) {
        return null
    }
    if (raw.startsWith("//") || raw.startsWith("data:")) {
        return null
    }
    if (Regex("^[A-Za-z][A-Za-z0-9+.-]*:").containsMatchIn(raw)) {
        return null
    }
    val cleaned = raw.substringBefore('#').substringBefore('?')
    val decoded = runCatching { Uri.decode(cleaned) }.getOrNull() ?: cleaned
    if (decoded.startsWith("/") || decoded.startsWith("\\")) {
        return null
    }
    val stack = baseSegments.filter { it.isNotEmpty() && it != "." }.toMutableList()
    for (part in decoded.replace('\\', '/').split('/')) {
        when (part) {
            "", "." -> continue
            ".." -> {
                if (stack.isEmpty()) {
                    return null
                }
                stack.removeAt(stack.lastIndex)
            }
            else -> {
                if (part.length > 255 || stack.size >= 32) {
                    return null
                }
                stack.add(part)
            }
        }
    }
    return stack.takeIf { it.isNotEmpty() }
}

/**
 * Folder path of the open document relative to its SAF tree root, derived from
 * the provider's document id (e.g. `primary:Documents/notes/a.md` in tree
 * `primary:Documents` -> `["notes"]`). Opaque provider ids resolve to the tree
 * root (empty list).
 */
internal fun relativeFolderSegments(treeId: String?, documentId: String?): List<String> {
    val doc = documentId?.takeIf { it.isNotBlank() } ?: return emptyList()
    val tree = treeId?.takeIf { it.isNotBlank() } ?: return emptyList()
    val docParts = doc.substringAfter(':', doc).split('/').filter { it.isNotEmpty() }
    val treeParts = tree.substringAfter(':', tree).split('/').filter { it.isNotEmpty() }
    // An empty `treeParts` is a volume-root tree (`primary:`); it prefixes every
    // document in the volume and resolves straight to the document's folder.
    if (docParts.isEmpty() || treeParts.size > docParts.size) {
        return emptyList()
    }
    val dirParts = docParts.dropLast(1)
    if (treeParts.size > dirParts.size ||
        dirParts.take(treeParts.size).zip(treeParts).any { it.first != it.second }
    ) {
        return emptyList()
    }
    return dirParts.drop(treeParts.size)
}

/** Resolve [rawSrc] against a document's folder inside its SAF tree root. */
internal fun resolveMarkdownImageSegments(
    treeId: String?,
    documentId: String?,
    rawSrc: String
): List<String>? {
    val base = relativeFolderSegments(treeId, documentId)
    return resolveRelativePath(base, rawSrc)
}

/**
 * Read up to [maxBytes] of an SVG document header, looping until EOF or the
 * buffer is full. Cloud / SAF `InputStream`s commonly return only a few bytes
 * per `read()`, so a single `read()` would truncate `<svg …>` and lose its
 * dimensions.
 */
internal fun readSvgHeader(input: InputStream, maxBytes: Int = 4096): String {
    val buffer = ByteArray(maxBytes.coerceAtLeast(0))
    var total = 0
    while (total < buffer.size) {
        val read = input.read(buffer, total, buffer.size - total)
        if (read <= 0) {
            break
        }
        total += read
    }
    return if (total > 0) String(buffer, 0, total, Charsets.UTF_8) else ""
}

/** Parse numeric `width`/`height` (or `viewBox`) from an SVG header. */
internal fun parseSvgDimensions(header: String): Pair<Int?, Int?> {
    val tag = Regex("<svg\\b[^>]*>", RegexOption.IGNORE_CASE).find(header)?.value ?: return null to null
    val viewBox = Regex(
        "(?:^|\\s)viewBox\\s*=\\s*[\"']\\s*[-0-9.]+[ ,]+[-0-9.]+[ ,]+([0-9.]+)[ ,]+([0-9.]+)\\s*[\"']",
        RegexOption.IGNORE_CASE
    ).find(tag)
    // Require a whitespace/tag boundary before the attribute name so
    // `stroke-width`, `data-width`, `data-height`, etc. never match.
    val widthAttr = Regex(
        "(?:^|\\s)width\\s*=\\s*[\"']\\s*([0-9.]+)\\s*(?:px)?\\s*[\"']",
        RegexOption.IGNORE_CASE
    ).find(tag)?.groupValues?.get(1)?.toFloatOrNull()
    val heightAttr = Regex(
        "(?:^|\\s)height\\s*=\\s*[\"']\\s*([0-9.]+)\\s*(?:px)?\\s*[\"']",
        RegexOption.IGNORE_CASE
    ).find(tag)?.groupValues?.get(1)?.toFloatOrNull()
    val width = (widthAttr ?: viewBox?.groupValues?.get(1)?.toFloatOrNull())
        ?.roundToInt()?.takeIf { it > 0 }
    val height = (heightAttr ?: viewBox?.groupValues?.get(2)?.toFloatOrNull())
        ?.roundToInt()?.takeIf { it > 0 }
    return width to height
}

internal fun escapeHtmlText(text: String): String {
    val builder = StringBuilder(text.length + 16)
    for (ch in text) {
        when (ch) {
            '&' -> builder.append("&amp;")
            '<' -> builder.append("&lt;")
            '>' -> builder.append("&gt;")
            '"' -> builder.append("&quot;")
            '\'' -> builder.append("&#39;")
            else -> builder.append(ch)
        }
    }
    return builder.toString()
}

internal fun unescapeHtmlText(text: String): String =
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&")

/**
 * Fill `src` for local Markdown image placeholders rendered by the Rust
 * renderer when [resolve] can resolve `data-src` to a safe local-media URL.
 * Unresolved images stay as the styled placeholder. Resolved images carry an
 * inline `onerror` so a stream failure falls back to the placeholder too.
 *
 * At most [maxResolutions] placeholders are resolved per page: the default
 * matches [LocalMediaStore.DEFAULT_MAX_ENTRIES] (256), the bounded capacity of
 * [LocalMediaStore], so registered tokens are not immediately evicted by
 * registrations later on the same page. Excess placeholders stay plain text.
 *
 * Resolution results are memoized by `rawSrc` so hundreds of repeated
 * references to the same missing image cost one provider lookup. Independently
 * of that cache, at most [maxAttempts] actual resolver calls are made (default
 * `maxResolutions * 2`) so a page of thousands of distinct missing images
 * cannot stall `renderExecutor`.
 */
internal fun injectResolvedImages(
    html: String,
    maxResolutions: Int = LocalMediaStore.DEFAULT_MAX_ENTRIES,
    maxAttempts: Int = maxResolutions * 2,
    resolve: (String) -> String?
): String {
    if (!html.contains("qmdv-md-img")) {
        return html
    }
    var resolvedCount = 0
    var attempts = 0
    val resolvedBySrc = HashMap<String, String?>()
    return MD_IMAGE_PLACEHOLDER.replace(html) { match ->
        val attrs = match.groupValues[1]
        val escapedSrc = match.groupValues[2]
        val escapedAlt = match.groupValues[3]
        val fallback = match.groupValues[4]
        if (resolvedCount >= maxResolutions) {
            return@replace match.value
        }
        val rawSrc = unescapeHtmlText(escapedSrc)
        val url = if (resolvedBySrc.containsKey(rawSrc)) {
            resolvedBySrc[rawSrc]
        } else {
            if (attempts >= maxAttempts) {
                return@replace match.value
            }
            attempts++
            val resolved = runCatching { resolve(rawSrc) }.getOrNull()
                ?.takeIf { it.isNotBlank() && it.startsWith("https://") }
            resolvedBySrc[rawSrc] = resolved
            resolved
        }
        if (url.isNullOrBlank()) {
            return@replace match.value
        }
        resolvedCount++
        "<span class=\"qmdv-image is-loaded\"$attrs>" +
            "<img class=\"qmdv-md-img\" data-src=\"$escapedSrc\" alt=\"$escapedAlt\" " +
            "src=\"${escapeHtmlText(url)}\" loading=\"lazy\" decoding=\"async\" " +
            "onerror=\"this.removeAttribute('src');var w=this.closest('.qmdv-image');" +
            "if(w)w.classList.remove('is-loaded');\">" +
            "<span class=\"qmdv-image-fallback\">$fallback</span></span>"
    }
}

private val MD_IMAGE_PLACEHOLDER = Regex(
    "<span class=\"qmdv-image\"([^>]*)>" +
        "<img class=\"qmdv-md-img\" data-src=\"([^\"]*)\" alt=\"([^\"]*)\">" +
        "<span class=\"qmdv-image-fallback\">(.*?)</span></span>",
    RegexOption.DOT_MATCHES_ALL
)

/**
 * Stream wrapper enforcing a hard byte ceiling on provider streams whose
 * declared `DocumentFile.length()` is unknown (`-1`). Reading more than [limit]
 * bytes throws [IOException]; the delegate is closed by [close].
 */
internal class BoundedInputStream(
    private val delegate: InputStream,
    private val limit: Long
) : InputStream() {
    private var bytesRead = 0L

    override fun read(): Int {
        val value = delegate.read()
        if (value < 0) {
            return -1
        }
        record(1)
        return value
    }

    override fun read(b: ByteArray, off: Int, len: Int): Int {
        if (len == 0) {
            return 0
        }
        // Ask for one byte past the remaining budget so an over-limit stream
        // is rejected immediately instead of being silently truncated.
        val remaining = (limit - bytesRead).coerceAtLeast(0L)
        val request = minOf(len.toLong(), remaining + 1L).toInt().coerceAtLeast(1)
        val read = delegate.read(b, off, request)
        if (read < 0) {
            return -1
        }
        record(read)
        return read
    }

    private fun record(count: Int) {
        bytesRead += count
        if (bytesRead > limit) {
            throw IOException("local media stream exceeds $limit bytes")
        }
    }

    override fun close() {
        delegate.close()
    }
}

private const val IMAGE_VIEWER_CSS = "*{box-sizing:border-box}" +
    "html,body{margin:0;padding:0;width:100%;height:100%;background:var(--bg);color:var(--fg);" +
    "-webkit-text-size-adjust:100%;font-family:-apple-system,Roboto,\"Noto Sans JP\",sans-serif}" +
    "body{display:flex;flex-direction:column;overflow:hidden}" +
    ".qmdv-image-viewer-stage{flex:1 1 auto;min-height:0;overflow:auto;" +
    "-webkit-overflow-scrolling:touch;touch-action:pan-x pan-y pinch-zoom;display:flex;" +
    "align-items:center;justify-content:center;padding:16px}" +
    ".qmdv-image-viewer-frame{display:flex;align-items:center;justify-content:center;padding:10px;" +
    "border-radius:10px;background-color:var(--checker-b);background-image:conic-gradient(" +
    "var(--checker-a) 90deg,var(--checker-b) 90deg 180deg,var(--checker-a) 180deg 270deg," +
    "var(--checker-b) 270deg);background-size:20px 20px;box-shadow:0 1px 4px rgba(0,0,0,0.18);" +
    "max-width:100%}" +
    ".qmdv-image-viewer-img{display:block;max-width:calc(100vw - 52px);" +
    "max-height:calc(100vh - 150px);width:auto;height:auto;object-fit:contain;" +
    "-webkit-user-drag:none;user-select:none;-webkit-user-select:none}" +
    "body.is-actual .qmdv-image-viewer-stage{align-items:flex-start;justify-content:flex-start}" +
    "body.is-actual .qmdv-image-viewer-frame{padding:0;background:transparent;box-shadow:none;" +
    "border-radius:0;margin:auto}" +
    "body.is-actual .qmdv-image-viewer-img{max-width:none;max-height:none;width:auto;height:auto}" +
    ".qmdv-image-viewer-error{font-size:13px;line-height:1.6;color:var(--fg);" +
    "background:var(--surface-alt);border:1px solid var(--border);border-radius:8px;" +
    "padding:16px 18px;margin:16px;text-align:center;max-width:calc(100vw - 64px)}" +
    ".qmdv-image-viewer-footer{flex:0 0 auto;display:flex;align-items:center;gap:10px;" +
    "padding:8px 14px calc(8px + env(safe-area-inset-bottom, 0px));" +
    "background:var(--surface-alt);border-top:1px solid var(--border);min-height:52px}" +
    ".qmdv-image-viewer-info{flex:1 1 auto;min-width:0;display:flex;flex-direction:column;gap:2px}" +
    ".qmdv-image-viewer-name{font-size:13px;font-weight:600;color:var(--fg);overflow:hidden;" +
    "text-overflow:ellipsis;white-space:nowrap}" +
    ".qmdv-image-viewer-meta{font-size:11px;color:var(--muted);white-space:nowrap;overflow:hidden;" +
    "text-overflow:ellipsis}" +
    ".qmdv-image-viewer-toggle{flex:0 0 auto;min-height:40px;padding:0 12px;border-radius:8px;" +
    "border:1px solid var(--border);background:var(--bg);color:var(--fg);font-size:12px;" +
    "font-family:inherit;cursor:pointer;-webkit-tap-highlight-color:transparent}"

/**
 * Standalone image viewer page: centered fit-to-screen image, checkerboard
 * behind transparency, tap-to-toggle actual-size / fit, footer with filename
 * and metadata, and page-level pinch zoom (`user-scalable=yes`).
 */
internal fun buildImageViewerPage(
    theme: String,
    name: String,
    imageUrl: String,
    meta: String,
    pageVars: String,
    themeScript: String,
    toggleActualLabel: String,
    toggleFitLabel: String,
    hint: String,
    loadErrorLabel: String
): String {
    val safeName = escapeHtmlText(name)
    val safeMeta = escapeHtmlText(meta)
    val safeUrl = escapeHtmlText(imageUrl)
    val safeHint = escapeHtmlText(hint)
    val safeLoadError = escapeHtmlText(loadErrorLabel)
    val actualJs = JSONObject.quote(toggleActualLabel)
    val fitJs = JSONObject.quote(toggleFitLabel)
    return buildString {
        append("<!DOCTYPE html><html lang=\"ja\" data-theme=\"").append(theme).append("\">")
        append("<head><meta charset=\"utf-8\">")
        append("<meta name=\"viewport\" content=\"width=device-width, initial-scale=1, maximum-scale=5, user-scalable=yes\">")
        append("<meta name=\"referrer\" content=\"no-referrer\">")
        append("<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; ")
        append("img-src 'self' data:; style-src 'unsafe-inline'; script-src 'unsafe-inline'; ")
        append("base-uri 'none'; form-action 'none'\">")
        append("<style>").append(pageVars).append(IMAGE_VIEWER_CSS)
        append("</style></head><body>")
        append("<div class=\"qmdv-image-viewer-stage\" id=\"stage\" role=\"img\" aria-label=\"")
        append(safeName).append("\" title=\"").append(safeHint).append("\">")
        append("<div class=\"qmdv-image-viewer-frame\">")
        append("<img id=\"image\" class=\"qmdv-image-viewer-img\" src=\"").append(safeUrl)
        append("\" alt=\"").append(safeName).append("\" onerror=\"this.style.display='none';")
        append("var e=document.getElementById('imageError');if(e){e.hidden=false;}\">")
        append("<div id=\"imageError\" class=\"qmdv-image-viewer-error\" role=\"alert\" hidden>")
        append(safeLoadError).append("</div></div></div>")
        append("<footer class=\"qmdv-image-viewer-footer\">")
        append("<div class=\"qmdv-image-viewer-info\"><span class=\"qmdv-image-viewer-name\">")
        append(safeName).append("</span><span class=\"qmdv-image-viewer-meta\">")
        append(safeMeta).append("</span></div>")
        append("<button type=\"button\" id=\"sizeToggle\" class=\"qmdv-image-viewer-toggle\" aria-pressed=\"false\" title=\"")
        append(safeHint).append("\">").append(escapeHtmlText(toggleActualLabel)).append("</button>")
        append("</footer><script>")
        append("(function(){var body=document.body,stage=document.getElementById(\"stage\"),")
        append("toggle=document.getElementById(\"sizeToggle\"),actual=false;")
        append("function setActual(next){actual=!!next;body.classList.toggle(\"is-actual\",actual);")
        append("if(toggle){toggle.textContent=actual?").append(fitJs).append(":").append(actualJs).append(";")
        append("toggle.setAttribute(\"aria-pressed\",actual?\"true\":\"false\");}")
        append("if(!actual&&stage){stage.scrollLeft=0;stage.scrollTop=0;}}")
        append("if(stage){stage.addEventListener(\"click\",function(){setActual(!actual);});}")
        append("if(toggle){toggle.addEventListener(\"click\",function(e){e.stopPropagation();setActual(!actual);});}")
        append("})();</script>")
        append(themeScript)
        append("</body></html>")
    }
}
