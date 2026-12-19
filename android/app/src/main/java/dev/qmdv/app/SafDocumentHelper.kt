package dev.qmdv.app

import android.content.ContentResolver
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.provider.DocumentsContract
import android.provider.OpenableColumns
import androidx.documentfile.provider.DocumentFile
import java.io.ByteArrayOutputStream
import java.io.IOException
import java.io.InputStream
import java.util.Locale

/**
 * Storage Access Framework (`content://`) helpers for bounded reads/writes,
 * persistable permission grants, filename/MIME classification, and cached
 * directory-tree traversal.
 */
internal object SafDocumentHelper {
    const val MAX_FILE_BYTES = 4 * 1024 * 1024
    const val MAX_TASK_WRITE_BYTES = 16 * 1024 * 1024
    const val DIR_CACHE_MAX_ENTRIES = 200
    const val TREE_MAX_DEPTH = 24
    const val TREE_MAX_ENTRIES = 4000

    private val MARKDOWN_EXTENSIONS = setOf(
        "md", "markdown", "mdown", "mkd", "mkdn", "mdx", "mdtxt", "mdtext"
    )

    fun persistedReadUris(contentResolver: ContentResolver): Set<String> =
        contentResolver.persistedUriPermissions
            .asSequence()
            .filter { it.isReadPermission }
            .mapTo(HashSet()) { it.uri.toString() }

    fun hasPersistedRead(contentResolver: ContentResolver, uri: Uri): Boolean =
        SessionStore.isGrantedUri(uri.toString(), persistedReadUris(contentResolver))

    fun uriExists(context: Context, uriText: String): Boolean {
        val uri = runCatching { Uri.parse(uriText) }.getOrNull() ?: return false
        return runCatching {
            DocumentFile.fromSingleUri(context, uri)?.exists() == true
        }.getOrDefault(false)
    }

    fun persistRead(contentResolver: ContentResolver, uri: Uri) {
        val rwFlags = Intent.FLAG_GRANT_READ_URI_PERMISSION or
            Intent.FLAG_GRANT_WRITE_URI_PERMISSION
        try {
            contentResolver.takePersistableUriPermission(uri, rwFlags)
            return
        } catch (_: SecurityException) {
            // Provider did not grant persistable write access; fall back to read-only.
        }
        try {
            contentResolver.takePersistableUriPermission(
                uri,
                Intent.FLAG_GRANT_READ_URI_PERMISSION
            )
        } catch (_: SecurityException) {
            // ACTION_VIEW grants are usually not persistable; reading still
            // works for the lifetime of this task.
        }
    }

    fun displayName(contentResolver: ContentResolver, uri: Uri): String? {
        try {
            contentResolver.query(
                uri,
                arrayOf(OpenableColumns.DISPLAY_NAME),
                null,
                null,
                null
            )?.use { cursor ->
                if (cursor.moveToFirst()) {
                    val column = cursor.getColumnIndex(OpenableColumns.DISPLAY_NAME)
                    if (column >= 0) {
                        val name = cursor.getString(column)
                        if (!name.isNullOrEmpty()) {
                            return name
                        }
                    }
                }
            }
        } catch (_: Throwable) {
            // Fall through to the path segment below.
        }
        return uri.lastPathSegment?.substringAfterLast('/')?.substringAfterLast(':')
    }

    fun readAllBytesBounded(
        contentResolver: ContentResolver,
        uri: Uri,
        maxBytes: Int
    ): ByteArray? = contentResolver.openInputStream(uri)?.use { input ->
        val out = ByteArrayOutputStream()
        val buf = ByteArray(16 * 1024)
        var total = 0
        while (true) {
            val read = input.read(buf)
            if (read <= 0) {
                break
            }
            total += read
            if (total > maxBytes) {
                return null
            }
            out.write(buf, 0, read)
        }
        out.toByteArray()
    }

    fun writeBytesToSafUri(contentResolver: ContentResolver, uri: Uri, data: ByteArray) {
        val stream = try {
            contentResolver.openOutputStream(uri, "wt")
        } catch (_: IllegalArgumentException) {
            null
        } ?: contentResolver.openOutputStream(uri, "w")
            ?: throw IOException("openOutputStream returned null")
        stream.use { output ->
            output.write(data)
            output.flush()
        }
    }

    /**
     * Read at most [maxFileBytes] + 4 bytes from [input]. When the limit cuts a
     * multi-byte UTF-8 character, the incomplete tail sequence is padded with
     * spaces (see [padIncompleteUtf8Tail]) so the page never ends with U+FFFD,
     * while keeping the byte count above the limit.
     */
    fun readLimited(input: InputStream, maxFileBytes: Int = MAX_FILE_BYTES): LimitedRead {
        val output = ByteArrayOutputStream()
        val buffer = ByteArray(64 * 1024)
        val limit = maxFileBytes + 4
        var total = 0
        var truncated = false
        while (true) {
            val read = input.read(buffer)
            if (read <= 0) {
                break
            }
            if (total + read > limit) {
                val allowed = limit - total
                if (allowed > 0) {
                    output.write(buffer, 0, allowed)
                }
                truncated = true
                break
            }
            output.write(buffer, 0, read)
            total += read
            if (total > maxFileBytes) {
                truncated = true
            }
        }
        return LimitedRead(
            output.toByteArray().also { bytes ->
                if (truncated) {
                    padIncompleteUtf8Tail(bytes)
                }
            },
            truncated
        )
    }

    /**
     * Replace only an incomplete trailing UTF-8 sequence with spaces so
     * decoding never ends with U+FFFD (``). Length stays above
     * [MAX_FILE_BYTES] so Rust `clamp_source` keeps emitting the banner.
     */
    private fun padIncompleteUtf8Tail(bytes: ByteArray) {
        val boundary = utf8Boundary(bytes)
        if (boundary >= bytes.size) {
            return
        }
        for (index in boundary until bytes.size) {
            bytes[index] = ' '.code.toByte()
        }
    }

    /** Largest prefix length of [bytes] that ends on a complete UTF-8 sequence. */
    private fun utf8Boundary(bytes: ByteArray): Int {
        if (bytes.isEmpty()) {
            return 0
        }
        var index = bytes.size - 1
        var continuations = 0
        while (index > 0 && continuations < 3) {
            val byte = bytes[index].toInt() and 0xff
            if (byte and 0xC0 != 0x80) {
                break
            }
            index--
            continuations++
        }
        val lead = bytes[index].toInt() and 0xff
        val needed = when {
            lead and 0x80 == 0 -> 1
            lead and 0xE0 == 0xC0 -> 2
            lead and 0xF0 == 0xE0 -> 3
            lead and 0xF8 == 0xF0 -> 4
            else -> 1
        }
        return if (index + needed <= bytes.size) bytes.size else index
    }

    fun isMarkdownName(name: String): Boolean {
        // Rust `is_markdown_filename` requires a non-empty stem, so ".md" is
        // not Markdown (Kotlin's old substringAfterLast('.') returned "md").
        val dot = name.lastIndexOf('.')
        if (dot <= 0) {
            return false
        }
        val extension = name.substring(dot + 1).lowercase(Locale.ROOT)
        return extension in MARKDOWN_EXTENSIONS
    }

    fun isProbablyBinary(bytes: ByteArray): Boolean {
        val length = minOf(bytes.size, 8192)
        if (length == 0) {
            return false
        }
        var suspicious = 0
        for (index in 0 until length) {
            val byte = bytes[index].toInt() and 0xff
            if (byte == 0) {
                return true
            }
            val control = byte < 0x20 &&
                byte != 0x09 && byte != 0x0a && byte != 0x0d &&
                byte != 0x0c && byte != 0x08 && byte != 0x1b
            if (control || byte == 0x7f) {
                suspicious++
            }
        }
        return suspicious * 100 >= length * 15
    }

    fun treeIdOfDocument(root: DocumentFile): String? =
        runCatching { DocumentsContract.getTreeDocumentId(root.uri) }.getOrNull()
            ?: runCatching { DocumentsContract.getDocumentId(root.uri) }.getOrNull()

    fun sameTreeDocument(tabUri: Uri, root: DocumentFile): Boolean {
        // Compare authority + tree id: two SAF providers may reuse the same
        // tree document id (e.g. `primary:Documents`), and documents from a
        // different provider must never resolve images against this tree.
        val tabKey = SessionStore.treeGrantKey(tabUri) ?: return false
        val rootKey = SessionStore.treeGrantKey(root.uri) ?: return false
        return tabKey == rootKey
    }

    fun collectTreeRows(
        context: Context,
        dir: DocumentFile,
        depth: Int,
        expanded: Set<String>,
        showHiddenFiles: Boolean,
        dirCache: MutableMap<String, List<CachedEntry>>,
        out: MutableList<TreeRow>
    ) {
        if (depth > TREE_MAX_DEPTH || out.size > TREE_MAX_ENTRIES) {
            return
        }
        val entries = cachedEntries(dir, dirCache) ?: return
        for (entry in filterHiddenEntries(entries, showHiddenFiles)) {
            if (out.size > TREE_MAX_ENTRIES) {
                return
            }
            val key = entry.uri.toString()
            val isExpanded = expanded.contains(key)
            out.add(
                TreeRow(
                    uri = entry.uri,
                    name = entry.name.ifEmpty { "(無名)" },
                    depth = depth,
                    isDirectory = entry.isDirectory,
                    expanded = isExpanded,
                    key = key
                )
            )
            if (entry.isDirectory && isExpanded) {
                // Child directories are represented by tree-scoped document
                // URIs; `fromTreeUri` rebuilds a TreeDocumentFile so the next
                // `listFiles()` can query its children over SAF.
                val child = runCatching { DocumentFile.fromTreeUri(context, entry.uri) }
                    .getOrNull() ?: continue
                collectTreeRows(context, child, depth + 1, expanded, showHiddenFiles, dirCache, out)
            }
        }
    }

    /**
     * Return one directory's child entries from [dirCache], listing it once
     * with `listFiles()` on a miss. Metadata (`name` / `isDirectory`) is read
     * once per child and stored, so sorting / expanding never repeats IPC.
     */
    fun cachedEntries(
        dir: DocumentFile,
        dirCache: MutableMap<String, List<CachedEntry>>
    ): List<CachedEntry>? {
        val cacheKey = dir.uri.toString()
        dirCache[cacheKey]?.let { return it }
        val children = try {
            dir.listFiles()
        } catch (_: Throwable) {
            // Revoked permission / unreadable folder: do not cache the failure.
            return null
        }
        val entries = children
            .map { child ->
                CachedEntry(
                    uri = child.uri,
                    name = child.name ?: "",
                    isDirectory = child.isDirectory
                )
            }
            .sortedWith(
                compareByDescending<CachedEntry> { it.isDirectory }
                    .thenBy { it.name.lowercase(Locale.ROOT) }
            )
        dirCache[cacheKey] = entries
        return entries
    }
}
