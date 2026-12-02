package dev.qmdv.app

import org.json.JSONArray
import org.json.JSONObject
import java.io.File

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
        val tabs = normalizeTabs(state.tabs)
        val root = state.treeRootUri?.takeIf { it.startsWith(CONTENT_PREFIX) }
        val obj = JSONObject()
            .put("version", VERSION)
            .put("activeIndex", clampActive(state.activeIndex, tabs))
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
        val normalizedTabs = normalizeTabs(tabs)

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
            activeIndex = clampActive(obj.optInt("activeIndex", 0), normalizedTabs),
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
        val tabs = normalizeTabs(state.tabs).filter { isAllowed(it.uri) }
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

    fun normalizeTabs(tabs: List<SavedTab>): List<SavedTab> {
        val seen = HashSet<String>()
        val out = ArrayList<SavedTab>(minOf(tabs.size, MAX_TABS))
        for (tab in tabs) {
            if (!tab.uri.startsWith(CONTENT_PREFIX) || !seen.add(tab.uri)) {
                continue
            }
            out.add(
                SavedTab(
                    uri = tab.uri,
                    name = tab.name.ifBlank { tab.uri },
                    scrollY = tab.scrollY.coerceAtLeast(0)
                )
            )
            if (out.size >= MAX_TABS) {
                break
            }
        }
        return out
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
        file.writeText(encode(state), Charsets.UTF_8)
    }

    private fun clampActive(index: Int, tabs: List<SavedTab>): Int =
        if (tabs.isEmpty()) 0 else index.coerceIn(0, tabs.lastIndex)
}
