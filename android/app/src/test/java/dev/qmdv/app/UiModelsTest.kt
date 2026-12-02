package dev.qmdv.app

import android.content.Context
import androidx.test.core.app.ApplicationProvider
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** Pure model helpers shared by the Android UI. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34])
class UiModelsTest {

    @Test
    fun tocItemsKeepTheirLevelAndSlug() {
        val item = TocItem(level = 2, text = "概要", slug = "概要")
        assertEquals(2, item.level)
        assertEquals("概要", item.text)
        assertEquals("概要", item.slug)
    }

    @Test
    fun drawerModeHasExactlyTheTwoLists() {
        assertEquals(2, DrawerMode.entries.size)
        assertTrue(DrawerMode.entries.contains(DrawerMode.TREE))
        assertTrue(DrawerMode.entries.contains(DrawerMode.OUTLINE))
    }

    @Test
    fun treeRowsExposeDirectoryState() {
        val row = TreeRow(
            uri = android.net.Uri.parse("content://qmdv/docs"),
            name = "docs",
            depth = 1,
            isDirectory = true,
            expanded = false,
            key = "docs"
        )
        assertTrue(row.isDirectory)
        assertEquals(1, row.depth)
        assertEquals("docs", row.key)
    }

    @Test
    fun dpScalesWithTheDisplayDensity() {
        val context = ApplicationProvider.getApplicationContext<Context>()
        val density = context.resources.displayMetrics.density
        assertEquals((16 * density + 0.5f).toInt(), dp(context, 16))
        assertEquals(0, dp(context, 0))
    }
}
