package dev.qmdv.app

import android.content.Context
import android.content.res.ColorStateList
import android.graphics.Color
import android.graphics.Typeface
import android.net.Uri
import android.text.TextUtils
import android.util.TypedValue
import android.view.LayoutInflater
import android.view.ViewGroup
import android.widget.ImageButton
import android.widget.TextView
import androidx.appcompat.R as AppCompatR
import androidx.core.content.ContextCompat
import androidx.core.widget.ImageViewCompat
import androidx.recyclerview.widget.RecyclerView
import com.google.android.material.R as MaterialR

/** One heading of the table of contents returned by the Rust renderer. */
data class TocItem(val level: Int, val text: String, val slug: String)

/**
 * One open document tab.
 *
 * [html] is a cache of the rendered page: only the most recently used tabs keep
 * it (see `MainActivity.trimTabHtmlCache`) so opening many documents cannot
 * grow the heap without bound. When it is `null`, selecting the tab re-renders.
 * [renderedDark] records which theme family the cached HTML was rendered with
 * so `window.qmdvApplyTheme` can switch it in place.
 * [scrollY] restores the reading position and [searchQuery] the search.
 * [accessSeq] is an activity-wide, monotonically increasing "last used"
 * counter for the HTML cache: unlike [renderToken] (per-tab) it can order tabs
 * against each other, so the cache never evicts the tab the user just opened.
 * [localMediaTokens] is the exact set of `/local-media/<token>` tokens that
 * were registered while rendering [html]; [remoteMediaTokens] is the same for
 * `/remote-media/<token>` proxy tokens. Both are cleared whenever [html] is
 * dropped so pinning never trusts arbitrary document text.
 */
class DocTab(
    val id: Long,
    val uri: Uri?,
    val assetName: String?,
    val name: String,
    var html: String?,
    var toc: List<TocItem>,
    var scrollY: Int,
    var searchQuery: String,
    var renderToken: Int,
    var renderedDark: Boolean,
    var accessSeq: Long = 0L,
    var localMediaTokens: Set<String> = emptySet(),
    var remoteMediaTokens: Set<String> = emptySet(),
    var isMarkdownDoc: Boolean = false,
    var sourceUtf8Bytes: ByteArray? = null
)

/** One row of the SAF-backed folder tree. */
data class TreeRow(
    val uri: Uri,
    val name: String,
    val depth: Int,
    val isDirectory: Boolean,
    val expanded: Boolean,
    val key: String
)

/** One entry of the "最近" navigation segment. */
data class RecentEntry(
    val name: String,
    val uri: Uri,
    val isFolder: Boolean = false,
    /** Parent directory label (display only); derived when empty. */
    val parentDir: String = "",
    val openedAtMs: Long = 0L,
    /** Stable parent-directory key; derived from [uri] when empty. */
    val parentKey: String = ""
)

/**
 * One row of the grouped "最近" list: either a directory header or an entry.
 * Items keep their recency order inside each directory group.
 */
data class RecentRow(
    val label: String,
    val entry: RecentEntry? = null,
    val isHeader: Boolean = false
)

/** Fallback group label for recent entries with no known parent folder. */
internal const val RECENT_OTHER_GROUP = "その他"

/** Parent folder label for [entry], deriving it from the URI when missing. */
internal fun recentParentLabel(entry: RecentEntry): String =
    entry.parentDir.ifBlank { SessionStore.deriveParentDirLabel(entry.uri.toString()) }

/** Stable grouping key for [entry], independent of its display label. */
internal fun recentParentKey(entry: RecentEntry): String =
    entry.parentKey.ifBlank { SessionStore.deriveParentKey(entry.uri.toString()) }

/**
 * Group recent entries under parent directory headers.
 *
 * [entries] is expected in recency order (most recent first). Groups are
 * emitted in order of their most recently accessed member, while entries
 * inside each group keep the original recency order. Grouping uses the stable
 * directory key ([recentParentKey]) so two different folders with the same
 * short display name (e.g. `work/a/notes` and `work/b/notes`) stay separate;
 * [recentParentLabel] is only the header text.
 */
internal fun groupRecentEntries(entries: List<RecentEntry>): List<RecentRow> {
    val groups = LinkedHashMap<String, MutableList<RecentEntry>>()
    for (entry in entries) {
        groups.getOrPut(recentParentKey(entry)) { mutableListOf() }.add(entry)
    }
    val rows = ArrayList<RecentRow>(entries.size + groups.size)
    for (items in groups.values) {
        val label = recentParentLabel(items.first()).ifBlank { RECENT_OTHER_GROUP }
        rows.add(RecentRow(label = label, isHeader = true))
        for (item in items) {
            rows.add(RecentRow(label = item.name, entry = item))
        }
    }
    return rows
}

/** Hide `.`-prefixed entries only when the user turned hidden files off. */
internal fun filterHiddenEntries(
    entries: List<CachedEntry>,
    showHidden: Boolean
): List<CachedEntry> =
    if (showHidden) entries else entries.filterNot { it.name.startsWith(".") }

/** One cached result of a SAF directory listing (one Binder round-trip). */
data class CachedEntry(
    val uri: Uri,
    val name: String,
    val isDirectory: Boolean
)

/** Which list the navigation bottom sheet shows. */
enum class DrawerMode { OUTLINE, TREE, RECENT }

/** In-app theme choice; persisted as [key] in SharedPreferences. */
enum class ThemeMode(val key: String) {
    SYSTEM("system"),
    LIGHT("light"),
    DARK("dark"),
    AMOLED("amoled");

    companion object {
        fun fromKey(key: String?): ThemeMode =
            entries.firstOrNull { it.key == key } ?: SYSTEM
    }
}

/** Result of a bounded file read. [truncated] means the source was longer. */
data class LimitedRead(val bytes: ByteArray, val truncated: Boolean)

internal fun dp(context: Context, value: Int): Int =
    (value * context.resources.displayMetrics.density + 0.5f).toInt()

/** Resolve a Material/AppCompat theme color without depending on night mode. */
internal fun themeColor(context: Context, attr: Int, fallback: Int = Color.BLACK): Int {
    val value = TypedValue()
    if (!context.theme.resolveAttribute(attr, value, true)) {
        return fallback
    }
    return if (value.resourceId != 0) {
        ContextCompat.getColor(context, value.resourceId)
    } else {
        value.data
    }
}

/**
 * Case-insensitive substring filter shared by the navigation lists. Matches are
 * flattened (depth 0) because a filtered tree no longer has a meaningful
 * hierarchy.
 */
internal fun filterTreeRows(rows: List<TreeRow>, query: String): List<TreeRow> {
    val needle = query.trim()
    if (needle.isEmpty()) {
        return rows
    }
    return rows.filter { it.name.contains(needle, ignoreCase = true) }
        .map { it.copy(depth = 0) }
}

/** Case-insensitive substring filter for the outline; matches are flattened. */
internal fun filterTocItems(items: List<TocItem>, query: String): List<TocItem> {
    val needle = query.trim()
    if (needle.isEmpty()) {
        return items
    }
    return items.filter { it.text.contains(needle, ignoreCase = true) }
        .map { it.copy(level = 1) }
}

/** Lazy folder tree list. */
class TreeAdapter(private val onClick: (TreeRow) -> Unit) :
    RecyclerView.Adapter<TreeAdapter.Holder>() {

    private val allItems = mutableListOf<TreeRow>()
    private val items = mutableListOf<TreeRow>()
    private var filterQuery = ""

    fun submit(rows: List<TreeRow>) {
        allItems.clear()
        allItems.addAll(rows)
        applyFilter()
    }

    /** Restrict the visible rows to case-insensitive [query] matches. */
    fun setFilter(query: String) {
        filterQuery = query
        applyFilter()
    }

    fun filter(): String = filterQuery

    private fun applyFilter() {
        items.clear()
        items.addAll(filterTreeRows(allItems, filterQuery))
        notifyDataSetChanged()
    }

    override fun onCreateViewHolder(parent: ViewGroup, viewType: Int): Holder {
        val text = LayoutInflater.from(parent.context)
            .inflate(R.layout.item_nav_row, parent, false) as TextView
        text.isSingleLine = true
        text.ellipsize = TextUtils.TruncateAt.MIDDLE
        return Holder(text)
    }

    override fun onBindViewHolder(holder: Holder, position: Int) {
        val row = items[position]
        val marker = when {
            row.isDirectory && row.expanded -> "▾"
            row.isDirectory -> "▸"
            else -> "·"
        }
        holder.text.text = "$marker ${row.name}"
        holder.text.setTypeface(null, if (row.isDirectory) Typeface.BOLD else Typeface.NORMAL)
        holder.text.setPaddingRelative(
            dp(holder.text.context, 12 + row.depth * 14),
            dp(holder.text.context, 10),
            dp(holder.text.context, 12),
            dp(holder.text.context, 10)
        )
        holder.text.contentDescription = row.name
        holder.text.setOnClickListener { onClick(row) }
    }

    override fun getItemCount(): Int = items.size

    class Holder(val text: TextView) : RecyclerView.ViewHolder(text)
}

/**
 * Table of contents list fed from the active tab.
 *
 * [setActiveSlug] implements the scroll-spy highlight: the row matching the
 * heading currently at the top of the WebView is painted with the accent colour
 * and a faint tinted background. The row keeps its 48dp height and ripple
 * foreground from `item_outline_row.xml`.
 */
class OutlineAdapter(private val onClick: (TocItem) -> Unit) :
    RecyclerView.Adapter<OutlineAdapter.Holder>() {

    private val allItems = mutableListOf<TocItem>()
    private val items = mutableListOf<TocItem>()
    private var activeSlug: String? = null
    private var filterQuery = ""

    fun submit(rows: List<TocItem>) {
        allItems.clear()
        allItems.addAll(rows)
        // Keep a still-valid highlight when the outline is refreshed (theme or
        // tab change), but never point at a heading that no longer exists.
        if (activeSlug != null && allItems.none { it.slug == activeSlug }) {
            activeSlug = null
        }
        applyFilter()
    }

    /** Restrict the visible headings to case-insensitive [query] matches. */
    fun setFilter(query: String) {
        filterQuery = query
        applyFilter()
    }

    fun filter(): String = filterQuery

    private fun applyFilter() {
        items.clear()
        items.addAll(filterTocItems(allItems, filterQuery))
        notifyDataSetChanged()
    }

    /**
     * Highlight [slug] and return its row index (-1 when the heading is not in
     * the outline, e.g. a page without headings).
     */
    fun setActiveSlug(slug: String?): Int {
        val target = slug
            ?.takeIf { it.isNotEmpty() }
            ?.takeIf { candidate -> allItems.any { it.slug == candidate } }
        if (target == activeSlug) {
            return items.indexOfFirst { it.slug == activeSlug }
        }
        val previousIndex = items.indexOfFirst { it.slug == activeSlug }
        activeSlug = target
        val nextIndex = items.indexOfFirst { it.slug == target }
        if (previousIndex >= 0) {
            notifyItemChanged(previousIndex)
        }
        if (nextIndex >= 0 && nextIndex != previousIndex) {
            notifyItemChanged(nextIndex)
        }
        return nextIndex
    }

    fun activeSlug(): String? = activeSlug

    override fun onCreateViewHolder(parent: ViewGroup, viewType: Int): Holder {
        val text = LayoutInflater.from(parent.context)
            .inflate(R.layout.item_outline_row, parent, false) as TextView
        text.isSingleLine = true
        text.ellipsize = TextUtils.TruncateAt.END
        return Holder(text)
    }

    override fun onBindViewHolder(holder: Holder, position: Int) {
        val item = items[position]
        val level = item.level.coerceIn(1, 6)
        val active = item.slug == activeSlug
        val context = holder.text.context
        val accent = themeColor(context, AppCompatR.attr.colorPrimary, Color.BLUE)
        val normal = themeColor(context, MaterialR.attr.colorOnSurface, Color.BLACK)
        holder.text.text = item.text
        holder.text.setTextColor(if (active) accent else normal)
        holder.text.setTypeface(
            null,
            if (active || level <= 2) Typeface.BOLD else Typeface.NORMAL
        )
        holder.text.setBackgroundColor(
            if (active) withAlpha(accent, ACTIVE_TINT_ALPHA) else Color.TRANSPARENT
        )
        holder.text.setPaddingRelative(
            dp(context, 12 + (level - 1) * 14),
            dp(context, 10),
            dp(context, 12),
            dp(context, 10)
        )
        holder.text.contentDescription = item.text
        holder.text.setOnClickListener { onClick(item) }
    }

    override fun getItemCount(): Int = items.size

    class Holder(val text: TextView) : RecyclerView.ViewHolder(text)

    private companion object {
        /** ~13% accent tint: visible in light / dark / AMOLED, still subtle. */
        const val ACTIVE_TINT_ALPHA = 0x22
    }
}

/** Replace only the alpha channel of [color]. */
internal fun withAlpha(color: Int, alpha: Int): Int =
    (color and 0x00FFFFFF) or ((alpha and 0xFF) shl 24)

/** Recently opened documents (most recent first), grouped by parent folder. */
class RecentAdapter(private val onClick: (RecentEntry) -> Unit) :
    RecyclerView.Adapter<RecentAdapter.Holder>() {

    private val rows = mutableListOf<RecentRow>()

    fun submit(entries: List<RecentEntry>) {
        rows.clear()
        rows.addAll(groupRecentEntries(entries))
        notifyDataSetChanged()
    }

    override fun getItemViewType(position: Int): Int =
        if (rows[position].isHeader) TYPE_HEADER else TYPE_ITEM

    override fun onCreateViewHolder(parent: ViewGroup, viewType: Int): Holder {
        val text = LayoutInflater.from(parent.context)
            .inflate(R.layout.item_nav_row, parent, false) as TextView
        text.isSingleLine = true
        text.ellipsize = TextUtils.TruncateAt.MIDDLE
        return Holder(text)
    }

    override fun onBindViewHolder(holder: Holder, position: Int) {
        val row = rows[position]
        val context = holder.text.context
        if (row.isHeader) {
            val accent = themeColor(context, AppCompatR.attr.colorPrimary, Color.BLUE)
            holder.text.text = row.label
            holder.text.setTypeface(null, Typeface.BOLD)
            holder.text.setTextColor(accent)
            holder.text.setTextSize(TypedValue.COMPLEX_UNIT_SP, 12f)
            holder.text.minHeight = dp(context, 36)
            holder.text.setPaddingRelative(
                dp(context, 16),
                dp(context, 10),
                dp(context, 16),
                dp(context, 4)
            )
            holder.text.contentDescription = row.label
            holder.text.isClickable = false
            holder.text.setOnClickListener(null)
        } else {
            val item = row.entry ?: return
            val normal = themeColor(context, MaterialR.attr.colorOnSurface, Color.BLACK)
            holder.text.text = if (item.isFolder) "▸ ${item.name}" else item.name
            holder.text.setTypeface(null, Typeface.NORMAL)
            holder.text.setTextColor(normal)
            holder.text.setTextSize(TypedValue.COMPLEX_UNIT_SP, 14f)
            holder.text.minHeight = dp(context, 48)
            holder.text.setPaddingRelative(
                dp(context, 28),
                dp(context, 10),
                dp(context, 16),
                dp(context, 10)
            )
            holder.text.contentDescription = item.uri.toString()
            holder.text.isClickable = true
            holder.text.setOnClickListener { onClick(item) }
        }
    }

    override fun getItemCount(): Int = rows.size

    class Holder(val text: TextView) : RecyclerView.ViewHolder(text)

    private companion object {
        const val TYPE_HEADER = 0
        const val TYPE_ITEM = 1
    }
}

/** Open-tab list shown in the "タブ N" bottom sheet. */
class TabsAdapter(
    private val onSelect: (Int) -> Unit,
    private val onClose: (Int) -> Unit,
    private val onLongClick: (android.view.View, Int) -> Unit = { _, _ -> }
) : RecyclerView.Adapter<TabsAdapter.Holder>() {

    private val items = mutableListOf<DocTab>()
    private var activeIndex = -1

    fun submit(tabs: List<DocTab>, active: Int) {
        items.clear()
        items.addAll(tabs)
        activeIndex = active
        notifyDataSetChanged()
    }

    override fun onCreateViewHolder(parent: ViewGroup, viewType: Int): Holder {
        val root = LayoutInflater.from(parent.context)
            .inflate(R.layout.item_tab_row, parent, false)
        return Holder(root)
    }

    override fun onBindViewHolder(holder: Holder, position: Int) {
        val tab = items[position]
        val context = holder.root.context
        val active = position == activeIndex
        val accent = themeColor(context, AppCompatR.attr.colorPrimary, Color.BLUE)
        val text = themeColor(context, MaterialR.attr.colorOnSurface, Color.BLACK)
        val muted = themeColor(context, MaterialR.attr.colorOnSurfaceVariant, Color.GRAY)
        holder.title.text = tab.name
        holder.title.setTextColor(if (active) accent else text)
        holder.title.setTypeface(null, if (active) Typeface.BOLD else Typeface.NORMAL)
        ImageViewCompat.setImageTintList(
            holder.close,
            ColorStateList.valueOf(muted)
        )
        holder.root.setOnClickListener { onSelect(position) }
        holder.close.setOnClickListener { onClose(position) }
        holder.root.setOnLongClickListener { view ->
            onLongClick(view, position)
            true
        }
    }

    override fun getItemCount(): Int = items.size

    class Holder(val root: android.view.View) : RecyclerView.ViewHolder(root) {
        val title: TextView = root.findViewById(R.id.tabRowTitle)
        val close: ImageButton = root.findViewById(R.id.tabRowClose)
    }
}
