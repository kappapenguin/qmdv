package dev.qmdv.app

import android.net.Uri
import android.provider.DocumentsContract
import org.json.JSONArray
import org.json.JSONObject
import org.json.JSONTokener
import java.io.File
import java.util.Locale

/** One restorable tab. Only SAF `content://` documents are ever stored. */
data class SavedTab(
    val uri: String,
    val name: String,
    val scrollY: Int
)

/** One "最近" entry; [isFolder] makes a tap reopen the SAF tree instead. */
data class SavedRecent(
    val uri: String,
    val name: String,
    val isFolder: Boolean,
    val openedAtMs: Long,
    /** Display label of the parent folder; never used as the grouping key. */
    val parentDir: String = "",
    /** Stable parent-directory grouping key. */
    val parentKey: String = ""
)

/** Everything that survives a process death / relaunch. */
data class SessionState(
    val tabs: List<SavedTab> = emptyList(),
    val activeIndex: Int = 0,
    val treeRootUri: String? = null,
    val expandedTreeKeys: List<String> = emptyList(),
    val recent: List<SavedRecent> = emptyList()
)

/**
 * Pure-Kotlin persistence for [SessionState].
 *
 * JSON encoding / decoding and every normalisation rule ([MAX_TABS],
 * [MAX_RECENT], deduplication, permission filtering) live here so they can be
 * exercised by JVM tests without an Activity or a WebView. File I/O is a thin
 * wrapper around these functions; callers run [save] off the main thread.
 */
object SessionStore {

    const val FILE_NAME = "session.json"
    const val VERSION = 2
    const val MAX_TABS = 20
    const val MAX_EXPANDED = 50
    const val MAX_RECENT = 20

    /** Pre-`session.json` files (and leftover temp files) removed on startup. */
    private val LEGACY_FILE_NAMES = listOf(
        "session_v1.json",
        "session_v1.json.tmp",
        "session_v2.json",
        "session_v2.json.tmp"
    )
    private const val CONTENT_PREFIX = "content://"

    // ------------------------------------------------------------------
    // Encode / decode
    // ------------------------------------------------------------------

    fun encode(state: SessionState): String {
        val activeUri = state.tabs.getOrNull(state.activeIndex)?.uri
        val tabs = normalizeTabs(state.tabs, state.activeIndex)
        // Re-map the active index after deduplication / capping so it always
        // points at the same URI (or 0 when that URI is not persisted).
        val active = if (tabs.isEmpty()) {
            0
        } else {
            tabs.indexOfFirst { it.uri == activeUri }.coerceAtLeast(0)
        }
        val root = state.treeRootUri?.takeIf { it.startsWith(CONTENT_PREFIX) }
        val obj = JSONObject()
            .put("version", VERSION)
            .put("activeIndex", clampActive(active, tabs))
            .put("tabs", JSONArray().apply {
                for (tab in tabs) {
                    put(
                        JSONObject()
                            .put("uri", tab.uri)
                            .put("name", tab.name)
                            .put("scrollY", tab.scrollY.coerceAtLeast(0))
                    )
                }
            })
            .put("expandedTreeKeys", JSONArray(normalizeExpanded(state.expandedTreeKeys)))
            .put("recent", JSONArray().apply {
                for (entry in normalizeRecent(state.recent)) {
                    val item = JSONObject()
                        .put("uri", entry.uri)
                        .put("name", entry.name)
                        .put("isFolder", entry.isFolder)
                        .put("openedAtMs", entry.openedAtMs)
                    item
                        .put("parentDir", entry.parentDir)
                        .put("parentKey", entry.parentKey)
                    put(item)
                }
            })
        if (root != null) {
            obj.put("treeRootUri", root)
        }
        return obj.toString()
    }

    /**
     * Strictly decode a persisted session payload. Returns `null` for a
     * missing / blank / malformed payload, a non-object JSON root, or any
     * schema version other than [VERSION]; [decode] keeps its lenient
     * `SessionState()` fallback, while file loading uses this to detect a
     * corrupt `session.json` that must be replaced.
     */
    fun decodeStrict(raw: String?): SessionState? {
        if (raw.isNullOrBlank()) {
            return null
        }
        val text = raw.removePrefix("\uFEFF").trim()
        if (text.isEmpty()) {
            return null
        }
        val value = runCatching { JSONTokener(text).nextValue() }.getOrNull()
        val obj = value as? JSONObject ?: return null
        val version = obj.opt("version")
        if (version !is Number || version.toInt() != VERSION) {
            return null
        }

        val tabs = ArrayList<SavedTab>()
        obj.optJSONArray("tabs")?.let { array ->
            for (index in 0 until array.length()) {
                val item = array.optJSONObject(index) ?: continue
                val uri = item.optString("uri")
                if (uri.isEmpty()) {
                    continue
                }
                tabs.add(
                    SavedTab(
                        uri = uri,
                        name = item.optString("name").ifEmpty { uri },
                        scrollY = item.optInt("scrollY", 0).coerceAtLeast(0)
                    )
                )
            }
        }
        val rawActiveIndex = obj.optInt("activeIndex", 0)
        val activeUri = tabs.getOrNull(rawActiveIndex)?.uri
        val normalizedTabs = normalizeTabs(tabs, rawActiveIndex)
        val active = if (normalizedTabs.isEmpty()) {
            0
        } else {
            normalizedTabs.indexOfFirst { it.uri == activeUri }.coerceAtLeast(0)
        }

        val expanded = ArrayList<String>()
        obj.optJSONArray("expandedTreeKeys")?.let { array ->
            for (index in 0 until array.length()) {
                val key = array.optString(index)
                if (key.isNotEmpty()) {
                    expanded.add(key)
                }
            }
        }

        val recent = ArrayList<SavedRecent>()
        obj.optJSONArray("recent")?.let { array ->
            for (index in 0 until array.length()) {
                val item = array.optJSONObject(index) ?: continue
                val uri = item.optString("uri")
                if (uri.isEmpty()) {
                    continue
                }
                recent.add(
                    SavedRecent(
                        uri = uri,
                        name = item.optString("name").ifEmpty { uri },
                        isFolder = item.optBoolean("isFolder", false),
                        openedAtMs = item.optLong("openedAtMs", 0L).coerceAtLeast(0L),
                        parentDir = item.optString("parentDir", ""),
                        parentKey = item.optString("parentKey", "")
                    )
                )
            }
        }

        return SessionState(
            tabs = normalizedTabs,
            activeIndex = clampActive(active, normalizedTabs),
            treeRootUri = obj.optString("treeRootUri").takeIf { it.startsWith(CONTENT_PREFIX) },
            expandedTreeKeys = normalizeExpanded(expanded),
            recent = normalizeRecent(recent)
        )
    }

    fun decode(raw: String?): SessionState = decodeStrict(raw) ?: SessionState()

    // ------------------------------------------------------------------
    // Normalisation / filtering
    // ------------------------------------------------------------------

    /**
     * Drop everything whose SAF grant is no longer held. [isAllowed] is the
     * caller's persisted-permission check; asset tabs are never present here
     * because [encode] only stores `content://` URIs.
     */
    fun filter(state: SessionState, isAllowed: (String) -> Boolean): SessionState {
        val tabs = normalizeTabs(state.tabs, state.activeIndex).filter { isAllowed(it.uri) }
        val root = state.treeRootUri
            ?.takeIf { it.startsWith(CONTENT_PREFIX) && isAllowed(it) }
        val activeUri = state.tabs.getOrNull(state.activeIndex)?.uri
        val active = tabs.indexOfFirst { it.uri == activeUri }.coerceAtLeast(0)
        return SessionState(
            tabs = tabs,
            activeIndex = clampActive(active, tabs),
            treeRootUri = root,
            expandedTreeKeys = if (root == null) {
                emptyList()
            } else {
                normalizeExpanded(state.expandedTreeKeys)
            },
            recent = normalizeRecent(state.recent).filter { isAllowed(it.uri) }
        )
    }

    /** Add (or move) [entry] to the head of the recent list, capped. */
    fun addRecent(
        existing: List<SavedRecent>,
        entry: SavedRecent,
        max: Int = MAX_RECENT
    ): List<SavedRecent> {
        if (!entry.uri.startsWith(CONTENT_PREFIX)) {
            return normalizeRecent(existing).take(max)
        }
        val merged = ArrayList<SavedRecent>(minOf(existing.size + 1, max))
        merged.add(entry.copy(openedAtMs = entry.openedAtMs.coerceAtLeast(0L)))
        for (old in existing) {
            if (old.uri == entry.uri) {
                continue
            }
            merged.add(old)
        }
        return normalizeRecent(merged).take(max)
    }

    /**
     * Deduplicate and cap the saved tabs.
     *
     * The tab list is ordered oldest → newest, so the cap keeps the **newest**
     * [MAX_TABS] entries (the old implementation kept the first/oldest and
     * silently dropped the tabs the user just opened). The tab at [activeIndex]
     * is always preserved: if it is older than the kept window, the oldest
     * non-active tab is dropped instead.
     */
    fun normalizeTabs(tabs: List<SavedTab>, activeIndex: Int = 0): List<SavedTab> {
        val seen = HashSet<String>()
        val unique = ArrayList<SavedTab>(minOf(tabs.size, MAX_TABS))
        for (tab in tabs) {
            if (!tab.uri.startsWith(CONTENT_PREFIX) || !seen.add(tab.uri)) {
                continue
            }
            unique.add(
                SavedTab(
                    uri = tab.uri,
                    name = tab.name.ifBlank { tab.uri },
                    scrollY = tab.scrollY.coerceAtLeast(0)
                )
            )
        }
        if (unique.size <= MAX_TABS) {
            return unique
        }
        val activeUri = tabs.getOrNull(activeIndex)?.uri
        val kept = unique.takeLast(MAX_TABS).toMutableList()
        if (activeUri != null && kept.none { it.uri == activeUri }) {
            unique.firstOrNull { it.uri == activeUri }?.let { kept[0] = it }
        }
        val keptUris = kept.mapTo(HashSet()) { it.uri }
        // Preserve the original (oldest → newest) order of the kept subset.
        return unique.filter { it.uri in keptUris }
    }

    fun normalizeExpanded(keys: List<String>): List<String> {
        val seen = HashSet<String>()
        val out = ArrayList<String>(minOf(keys.size, MAX_EXPANDED))
        for (key in keys) {
            if (!key.startsWith(CONTENT_PREFIX) || !seen.add(key)) {
                continue
            }
            out.add(key)
        }
        return if (out.size > MAX_EXPANDED) out.takeLast(MAX_EXPANDED) else out
    }

    fun normalizeRecent(entries: List<SavedRecent>): List<SavedRecent> {
        val seen = HashSet<String>()
        val out = ArrayList<SavedRecent>(minOf(entries.size, MAX_RECENT))
        for (entry in entries) {
            if (!entry.uri.startsWith(CONTENT_PREFIX) || !seen.add(entry.uri)) {
                continue
            }
            out.add(
                SavedRecent(
                    uri = entry.uri,
                    name = entry.name.ifBlank { entry.uri },
                    isFolder = entry.isFolder,
                    openedAtMs = entry.openedAtMs.coerceAtLeast(0L),
                    parentDir = entry.parentDir.trim(),
                    parentKey = entry.parentKey.trim()
                )
            )
            if (out.size >= MAX_RECENT) {
                break
            }
        }
        return out
    }

    /**
     * Directory label used for grouping in the "最近" list. Uses the recorded
     * [SavedRecent.parentDir] and falls back to a label derived from the SAF
     * document id / URI path segments when it is absent.
     */
    fun parentDirLabel(entry: SavedRecent): String =
        entry.parentDir.ifBlank { deriveParentDirLabel(entry.uri) }

    /** Stable grouping key for [entry], derived from its URI when unrecorded. */
    fun parentDirKey(entry: SavedRecent): String =
        entry.parentKey.ifBlank { deriveParentKey(entry.uri) }

    /**
     * Stable identity of the folder that contains [uriText].
     *
     * Combines the provider authority, volume (or tree for opaque ids) and the
     * parent directory path, so distinct folders with the same display name
     * (`work/a/notes` and `work/b/notes`) or different SAF providers that reuse
     * a tree id never share a group.
     *
     * Structured SAF ids (`volume:path`, i.e. containing `:`) are
     * volume-absolute: the key uses `authority|volume|parentPath` and never the
     * tree id, so the same file opened through different tree roots or through
     * OpenDocument converges onto one directory group. Opaque ids (no `:`) keep
     * the tree id as scope; non-SAF URIs fall back to authority plus parent
     * path segments.
     */
    internal fun deriveParentKey(uriText: String): String {
        if (uriText.isBlank()) {
            return ""
        }
        val uri = runCatching { Uri.parse(uriText) }.getOrNull() ?: return uriText
        val authority = (uri.authority ?: "").lowercase(Locale.ROOT)
        val treeId = runCatching {
            if (DocumentsContract.isTreeUri(uri)) {
                DocumentsContract.getTreeDocumentId(uri)
            } else {
                null
            }
        }.getOrNull()
        val docId = runCatching { DocumentsContract.getDocumentId(uri) }.getOrNull()
        val rawId = docId ?: treeId
        if (!rawId.isNullOrBlank()) {
            val structured = rawId.contains(':')
            val volume = rawId.substringBefore(':', "")
            val parts = safIdSegments(rawId)
            val parentParts = when {
                docId != null && parts.size >= 2 -> parts.dropLast(1)
                docId != null && parts.size == 1 -> safIdSegments(treeId ?: "")
                treeId != null && parts.size >= 2 -> parts.dropLast(1)
                else -> parts
            }
            val scope = if (structured) {
                volume
            } else {
                treeId?.takeIf { it.isNotBlank() } ?: volume
            }
            return "$authority|$scope|${parentParts.joinToString("/")}"
        }
        val segments = uriPathSegments(uri.pathSegments)
        val parentParts = if (segments.size >= 2) segments.dropLast(1) else segments
        return "$authority|${parentParts.joinToString("/")}"
    }

    /**
     * Best-effort parent directory name for a SAF document or tree URI.
     *
     * SAF document ids such as `primary:Documents/notes/readme.md` carry the
     * folder path after the volume prefix, so the second-to-last segment is
     * the parent folder. For opaque providers it falls back to the URI path
     * segments. Returns an empty string when no parent is known.
     */
    internal fun deriveParentDirLabel(uriText: String): String {
        if (uriText.isBlank()) {
            return ""
        }
        val uri = runCatching { Uri.parse(uriText) }.getOrNull() ?: return ""
        val treeId = runCatching {
            if (DocumentsContract.isTreeUri(uri)) {
                DocumentsContract.getTreeDocumentId(uri)
            } else {
                null
            }
        }.getOrNull()
        val docId = runCatching { DocumentsContract.getDocumentId(uri) }.getOrNull()
        if (!docId.isNullOrBlank() || !treeId.isNullOrBlank()) {
            if (!docId.isNullOrBlank()) {
                val parts = safIdSegments(docId)
                if (parts.size >= 2) {
                    return parts[parts.size - 2]
                }
                val treeParts = safIdSegments(treeId ?: "")
                if (treeParts.isNotEmpty()) {
                    return treeParts.last()
                }
            }
            if (!treeId.isNullOrBlank()) {
                val parts = safIdSegments(treeId)
                if (parts.size >= 2) {
                    return parts[parts.size - 2]
                }
                if (parts.isNotEmpty()) {
                    return parts.last()
                }
            }
            // SAF id was parsed cleanly (e.g. a file directly under volume root
            // `primary:` with no parent folder); do NOT fall back to raw URI
            // path segments which would return `"primary:"`.
            return ""
        }
        val segments = uriPathSegments(uri.pathSegments)
        if (segments.size >= 2) {
            return segments[segments.size - 2]
        }
        return ""
    }

    /**
     * Split the path portion of a SAF document / tree id after `:`. When the
     * id carries a volume prefix (`primary:Download/document/a.md`), folder
     * names such as `document` or `tree` are real user directories and must
     * never be filtered out; only bare structural tokens from non-SAF tree
     * URIs (`…/tree/document`) are dropped.
     */
    private fun safIdSegments(id: String): List<String> {
        val structured = id.contains(':')
        return id.substringAfter(':', id)
            .split('/')
            .filter { it.isNotEmpty() && (structured || (it != "tree" && it != "document")) }
    }

    /**
     * Drop SAF structural URI path segments (`tree` / `document`) that are not
     * folder names; if only those remain the caller falls back to `"その他"`.
     */
    private fun uriPathSegments(raw: List<String>): List<String> =
        raw.filter { it.isNotEmpty() && it != "tree" && it != "document" }

    // ------------------------------------------------------------------
    // File I/O (small JSON file; callers must stay off the main thread)
    // ------------------------------------------------------------------

    /**
     * Remove the pre-`session.json` files (`session_v1.json`,
     * `session_v2.json`) and any leftover temp files so an old session is
     * dropped cleanly instead of being read as current state.
     */
    fun deleteLegacySessionFile(filesDir: File) {
        for (name in LEGACY_FILE_NAMES) {
            val legacy = File(filesDir, name)
            if (legacy.isFile) {
                legacy.delete()
            }
        }
    }

    /** Replace a broken/unreadable session file with a valid empty v2 file. */
    private fun recreateEmptySession(file: File): SessionState {
        runCatching {
            if (file.exists()) {
                file.delete()
            }
        }
        val empty = SessionState()
        runCatching { save(file, empty) }
        return empty
    }

    fun load(file: File): SessionState? {
        if (!file.exists()) {
            return null
        }
        val decoded = runCatching {
            decodeStrict(file.readText(Charsets.UTF_8))
        }.getOrNull()
        if (decoded != null) {
            return decoded
        }
        // Malformed JSON, wrong schema version, non-object root or an I/O
        // error: delete the broken file and immediately recreate it empty so
        // the next launch starts from a valid v2 session.
        return recreateEmptySession(file)
    }

    /** Convenience used on launch: load then silently drop revoked URIs. */
    fun load(file: File, isAllowed: (String) -> Boolean): SessionState? =
        load(file)?.let { filter(it, isAllowed) }

    fun save(file: File, state: SessionState) {
        file.parentFile?.mkdirs()
        val payload = encode(state)
        // 一時ファイルに書いてから差し替える。書き込み途中でプロセスが死んでも
        // 壊れた JSON を残して全タブを失わないようにする。
        val tmp = File(file.parentFile, file.name + ".tmp")
        tmp.writeText(payload, Charsets.UTF_8)
        if (!tmp.renameTo(file)) {
            // 一部のファイルシステムは既存ファイルへの rename を拒否する。
            // Files.move にフォールバックし、可能なら ATOMIC_MOVE を使う。
            val source = tmp.toPath()
            val target = file.toPath()
            try {
                java.nio.file.Files.move(
                    source,
                    target,
                    java.nio.file.StandardCopyOption.REPLACE_EXISTING,
                    java.nio.file.StandardCopyOption.ATOMIC_MOVE
                )
            } catch (_: Exception) {
                java.nio.file.Files.move(
                    source,
                    target,
                    java.nio.file.StandardCopyOption.REPLACE_EXISTING
                )
            }
        }
    }

    // ------------------------------------------------------------------
    // SAF grant coverage
    // ------------------------------------------------------------------

    /**
     * Identifies the persisted SAF tree that owns [uri], or `null` when the URI
     * is not tree-based.
     *
     * `OpenDocumentTree` grants a *tree* URI (`…/tree/<id>`), while files opened
     * inside it have a *document* URI (`…/tree/<id>/document/<id>`).
     * `DocumentsContract.getTreeDocumentId` returns `<id>` for both forms, so
     * comparing authority + tree id lets a child inherit its tree's grant.
     */
    internal fun treeGrantKey(uri: Uri): String? {
        if (!DocumentsContract.isTreeUri(uri)) {
            return null
        }
        val authority = uri.authority?.lowercase(Locale.ROOT) ?: return null
        val treeId = runCatching { DocumentsContract.getTreeDocumentId(uri) }.getOrNull()
            // Fallback for providers whose tree URI is shaped like a document.
            ?: runCatching { DocumentsContract.getDocumentId(uri) }.getOrNull()
            ?: return null
        return "$authority/$treeId"
    }

    /**
     * Canonical `…/tree/<id>` URI for a SAF tree or a document inside one.
     * `DocumentFile.fromTreeUri` expects the pure tree form, so document URIs
     * inside a tree are normalised here.
     */
    internal fun treeUriOf(uri: Uri): Uri? {
        if (!DocumentsContract.isTreeUri(uri)) {
            return null
        }
        // `tree/<id>` already is the persisted form.
        if (uri.pathSegments.size == 2) {
            return uri
        }
        val authority = uri.authority ?: return null
        val treeId = runCatching { DocumentsContract.getTreeDocumentId(uri) }.getOrNull()
            ?: return null
        return runCatching {
            DocumentsContract.buildTreeDocumentUri(authority, treeId)
        }.getOrNull()
    }

    /**
     * Whether [uriText] is covered by any persisted [grants]: either an exact
     * match or a document inside a tree whose tree URI was granted.
     *
     * This replaces the old exact-match check, which dropped every file opened
     * from a SAF folder after a restart (the persisted grant names the tree,
     * not each document).
     */
    internal fun isGrantedUri(uriText: String, grants: Collection<String>): Boolean {
        if (uriText in grants) {
            return true
        }
        val uri = runCatching { Uri.parse(uriText) }.getOrNull() ?: return false
        val key = treeGrantKey(uri) ?: return false
        return grants.any { grant ->
            val grantUri = runCatching { Uri.parse(grant) }.getOrNull() ?: return@any false
            // Only a pure tree grant (`.../tree/<id>`, two path segments)
            // covers its documents. A persisted single-document URI inside a
            // tree must not be widened to the whole tree.
            grantUri.pathSegments.size == 2 && treeGrantKey(grantUri) == key
        }
    }

    private fun clampActive(index: Int, tabs: List<SavedTab>): Int =
        if (tabs.isEmpty()) 0 else index.coerceIn(0, tabs.lastIndex)
}
