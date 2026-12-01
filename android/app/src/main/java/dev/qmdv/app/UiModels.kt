package dev.qmdv.app

import android.content.Context
import android.graphics.Typeface
import android.net.Uri
import android.text.TextUtils
import android.util.TypedValue
import android.view.ViewGroup
import android.widget.TextView
import androidx.recyclerview.widget.RecyclerView

/** One heading of the table of contents returned by the Rust renderer. */
data class TocItem(val level: Int, val text: String, val slug: String)

/**
 * One open document tab.
 *
 * [html] is a cache of the rendered page: only the most recently used tabs keep
 * it (see `MainActivity.trimTabHtmlCache`) so opening many documents cannot
 * grow the heap without bound. When it is `null`, selecting the tab re-renders.
 * [renderedDark] records which theme the cached HTML was rendered with so a
 * theme switch/re-enable re-renders the page (syntax colours are baked in).
 * [scrollY] restores the reading position and [searchQuery] the search.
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
    var renderedDark: Boolean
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

/** Which list the navigation drawer shows. */
enum class DrawerMode { TREE, OUTLINE }

internal fun dp(context: Context, value: Int): Int =
    (value * context.resources.displayMetrics.density + 0.5f).toInt()

/** Lazy folder tree list. */
class TreeAdapter(private val onClick: (TreeRow) -> Unit) :
    RecyclerView.Adapter<TreeAdapter.Holder>() {

    private val items = mutableListOf<TreeRow>()

    fun submit(rows: List<TreeRow>) {
        items.clear()
        items.addAll(rows)
        notifyDataSetChanged()
    }

    override fun onCreateViewHolder(parent: ViewGroup, viewType: Int): Holder {
        val text = TextView(parent.context).apply {
            layoutParams = RecyclerView.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.WRAP_CONTENT
            )
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 14f)
            isSingleLine = true
            ellipsize = TextUtils.TruncateAt.MIDDLE
        }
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
        holder.text.setPadding(
            dp(holder.text.context, 8 + row.depth * 14),
            dp(holder.text.context, 10),
            dp(holder.text.context, 8),
            dp(holder.text.context, 10)
        )
        holder.text.setOnClickListener { onClick(row) }
    }

    override fun getItemCount(): Int = items.size

    class Holder(val text: TextView) : RecyclerView.ViewHolder(text)
}

/** Table of contents list fed from the active tab. */
class OutlineAdapter(private val onClick: (TocItem) -> Unit) :
    RecyclerView.Adapter<OutlineAdapter.Holder>() {

    private val items = mutableListOf<TocItem>()

    fun submit(rows: List<TocItem>) {
        items.clear()
        items.addAll(rows)
        notifyDataSetChanged()
    }

    override fun onCreateViewHolder(parent: ViewGroup, viewType: Int): Holder {
        val text = TextView(parent.context).apply {
            layoutParams = RecyclerView.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.WRAP_CONTENT
            )
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 14f)
            isSingleLine = true
            ellipsize = TextUtils.TruncateAt.END
        }
        return Holder(text)
    }

    override fun onBindViewHolder(holder: Holder, position: Int) {
        val item = items[position]
        val level = item.level.coerceIn(1, 6)
        holder.text.text = item.text
        holder.text.setTypeface(null, if (level <= 2) Typeface.BOLD else Typeface.NORMAL)
        holder.text.setPadding(
            dp(holder.text.context, 10 + (level - 1) * 14),
            dp(holder.text.context, 10),
            dp(holder.text.context, 10),
            dp(holder.text.context, 10)
        )
        holder.text.setOnClickListener { onClick(item) }
    }

    override fun getItemCount(): Int = items.size

    class Holder(val text: TextView) : RecyclerView.ViewHolder(text)
}
