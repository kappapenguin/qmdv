package dev.qmdv.app

import android.net.Uri
import android.provider.DocumentsContract
import org.json.JSONArray
import org.json.JSONObject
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
    val openedAtMs: Long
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

    const val FILE_NAME = "session_v1.json"
    const val MAX_TABS = 20
    const val MAX_EXPANDED = 50
    const val MAX_RECENT = 20

    private const val VERSION = 1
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
                    put(
                        JSONObject()
                            .put("uri", entry.uri)
                            .put("name", entry.name)
                            .put("isFolder", entry.isFolder)
                            .put("openedAtMs", entry.openedAtMs)
                    )
                }
            })
        if (root != null) {
            obj.put("treeRootUri", root)
        }
        return obj.toString()
    }

    fun decode(raw: String?): SessionState {
        if (raw.isNullOrBlank()) {
            return SessionState()
        }
        val obj = runCatching { JSONObject(raw) }.getOrNull() ?: return SessionState()
        if (obj.optInt("version", VERSION) != VERSION) {
            return SessionState()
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
                        openedAtMs = item.optLong("openedAtMs", 0L).coerceAtLeast(0L)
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
                    openedAtMs = entry.openedAtMs.coerceAtLeast(0L)
                )
            )
            if (out.size >= MAX_RECENT) {
                break
            }
        }
        return out
    }

    // ------------------------------------------------------------------
    // File I/O (small JSON file; callers must stay off the main thread)
    // ------------------------------------------------------------------

    fun load(file: File): SessionState? {
        if (!file.isFile) {
            return null
        }
        return runCatching { decode(file.readText(Charsets.UTF_8)) }.getOrNull()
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
     *
     * Older sessions stored `DocumentFile.uri` (a document URI), which
     * `DocumentFile.fromTreeUri` does not rebuild correctly. Normalising it
     * here keeps the tree restorable after an upgrade.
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
