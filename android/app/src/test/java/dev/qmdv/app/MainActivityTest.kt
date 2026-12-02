package dev.qmdv.app

import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Looper
import android.view.View
import android.view.ViewGroup
import android.widget.EditText
import android.widget.FrameLayout
import android.widget.ProgressBar
import android.widget.TextView
import androidx.documentfile.provider.DocumentFile
import androidx.recyclerview.widget.RecyclerView
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import com.google.android.material.bottomsheet.BottomSheetDialog
import com.google.android.material.switchmaterial.SwitchMaterial
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows
import org.robolectric.annotation.Config
import org.robolectric.shadows.ShadowDialog
import java.io.File

/** The activity shell (toolbar / bottom bar / search field / sheets) on the JVM. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34])
class MainActivityTest {

    @Test
    fun activityLaunchesWithTheWelcomeTabAndBottomChrome() {
        ActivityScenario.launch(MainActivity::class.java).use { scenario ->
            scenario.onActivity { activity ->
                assertNotNull(activity.findViewById<View>(R.id.toolbar))
                assertNotNull(activity.findViewById<View>(R.id.appBarLayout))
                assertNotNull(activity.findViewById<View>(R.id.webView))
                assertNotNull(activity.findViewById<View>(R.id.bottomBar))
                assertNotNull(activity.findViewById<View>(R.id.bottomChrome))

                // The permanent tab strip and the navigation drawer are gone.
                assertEquals(
                    0,
                    activity.resources.getIdentifier("tabBar", "id", activity.packageName)
                )
                assertEquals(
                    0,
                    activity.resources.getIdentifier("tabScroll", "id", activity.packageName)
                )
                assertEquals(
                    0,
                    activity.resources.getIdentifier("drawerLayout", "id", activity.packageName)
                )

                // The search field starts closed and the bottom bar is shown.
                assertEquals(
                    View.GONE,
                    activity.findViewById<View>(R.id.searchBar).visibility
                )
                assertEquals(
                    View.VISIBLE,
                    activity.findViewById<View>(R.id.bottomBar).visibility
                )
                assertNotNull(activity.findViewById<EditText>(R.id.searchInput))
                assertNotNull(activity.findViewById<TextView>(R.id.searchCount))

                // Tab count is expressed in the bottom bar instead of a tab strip.
                val tabsButton = activity.findViewById<TextView>(R.id.bottomTabsButton)
                assertTrue(
                    "tab count missing from the bottom bar: ${tabsButton.text}",
                    tabsButton.text.contains("1")
                )
            }
        }
    }

    @Test
    fun showTabIsIdempotentForTheAlreadyDisplayedTab() {
        ActivityScenario.launch(MainActivity::class.java).use { scenario ->
            scenario.onActivity { activity ->
                val tab = tabsOf(activity)[0]
                val showTab = MainActivity::class.java
                    .getDeclaredMethod("showTab", DocTab::class.java)
                showTab.isAccessible = true
                val sequence = MainActivity::class.java
                    .getDeclaredField("accessSequence")
                sequence.isAccessible = true
                val before = sequence.getLong(activity)

                showTab.invoke(activity, tab)

                assertEquals(
                    "re-showing the visible tab must not load or render it again",
                    before,
                    sequence.getLong(activity)
                )
            }
        }
    }

    @Test
    fun openingAFileReplacesTheWelcomeTabButLaterFilesAppend() {
        ActivityScenario.launch(MainActivity::class.java).use { scenario ->
            scenario.onActivity { activity ->
                val tabs = tabsOf(activity)
                assertEquals(1, tabs.size)
                assertEquals("welcome.md", tabs[0].assetName)

                val openUri = MainActivity::class.java
                    .getDeclaredMethod("openUri", Uri::class.java)
                openUri.isAccessible = true
                openUri.invoke(activity, Uri.parse("content://qmdv/doc/first.md"))

                assertEquals(
                    "the welcome tab must be replaced by the first real document",
                    1,
                    tabs.size
                )
                assertNull("welcome tab is still open", tabs[0].assetName)
                assertEquals("content://qmdv/doc/first.md", tabs[0].uri.toString())

                openUri.invoke(activity, Uri.parse("content://qmdv/doc/second.md"))
                assertEquals(
                    "a second real document must append a new tab",
                    2,
                    tabs.size
                )
                assertEquals("content://qmdv/doc/second.md", tabs[1].uri.toString())
            }
        }
    }

    @Test
    fun loadingProgressBarStartsHidden() {
        ActivityScenario.launch(MainActivity::class.java).use { scenario ->
            scenario.onActivity { activity ->
                val progress = activity.findViewById<ProgressBar>(R.id.loadingProgress)
                assertNotNull("the WebView loading indicator is missing", progress)
                assertEquals(
                    "small files must not flash the loading bar",
                    View.GONE,
                    progress.visibility
                )
            }
        }
    }

    @Test
    fun tabRowsHaveALongPressMenu() {
        ActivityScenario.launch(MainActivity::class.java).use { scenario ->
            scenario.onActivity { activity ->
                activity.findViewById<View>(R.id.bottomTabsButton).performClick()
            }
            Shadows.shadowOf(Looper.getMainLooper()).idle()
            val dialog = ShadowDialog.getLatestDialog() as BottomSheetDialog
            scenario.onActivity {
                val recycler = dialog.findViewById<RecyclerView>(R.id.tabsList)
                assertNotNull("tab list missing from the sheet", recycler)
                val adapter = recycler!!.adapter as TabsAdapter
                assertTrue(adapter.itemCount > 0)
                val holder = adapter.createViewHolder(recycler, 0)
                adapter.bindViewHolder(holder, 0)
                assertTrue(
                    "tab rows must be long-clickable",
                    holder.itemView.isLongClickable
                )
                // Opening the PopupMenu must not throw on the JVM.
                assertTrue(
                    "the long-press listener must consume the gesture",
                    holder.itemView.performLongClick()
                )
            }
            Shadows.shadowOf(Looper.getMainLooper()).idle()
            scenario.onActivity { dialog.dismiss() }
        }
    }

    @Test
    fun bottomBarIsTheLastChildAndSearchReplacesItInPlace() {
        ActivityScenario.launch(MainActivity::class.java).use { scenario ->
            scenario.onActivity { activity ->
                val mainContent = activity.findViewById<ViewGroup>(R.id.mainContent)
                val bottomChrome = activity.findViewById<View>(R.id.bottomChrome)
                assertTrue("mainContent has no children", mainContent.childCount > 0)
                assertEquals(
                    "bottom chrome must sit at the bottom of the phone layout",
                    bottomChrome,
                    mainContent.getChildAt(mainContent.childCount - 1)
                )
                assertEquals(
                    bottomChrome,
                    activity.findViewById<View>(R.id.searchBar).parent
                )
                assertEquals(
                    bottomChrome,
                    activity.findViewById<View>(R.id.bottomBar).parent
                )
            }
        }
    }

    @Test
    fun bottomBarAndSearchButtonsMeetThe48dpTouchTarget() {
        ActivityScenario.launch(MainActivity::class.java).use { scenario ->
            scenario.onActivity { activity ->
                val min = dp(activity, 48)
                val bottomButtons = listOf(
                    R.id.bottomNavButton,
                    R.id.bottomOpenButton,
                    R.id.bottomSearchButton,
                    R.id.bottomDisplayButton,
                    R.id.bottomTabsButton
                )
                for (id in bottomButtons) {
                    val view = activity.findViewById<View>(id)
                    assertNotNull(view)
                    assertTrue(
                        "bottom button $id is shorter than 48dp",
                        view.layoutParams.height >= min
                    )
                }
                val searchButtons = listOf(
                    R.id.searchClear,
                    R.id.searchPrev,
                    R.id.searchNext,
                    R.id.searchClose
                )
                for (id in searchButtons) {
                    val view = activity.findViewById<View>(id)
                    assertNotNull(view)
                    assertTrue(
                        "search button $id is shorter than 48dp",
                        view.layoutParams.height >= min
                    )
                }
            }
        }
    }

    @Test
    fun searchBarReplacesTheBottomBarAndBackClosesOnlyTheSearch() {
        ActivityScenario.launch(MainActivity::class.java).use { scenario ->
            // Seed a second tab so the old "back closes a tab" behaviour would
            // be observable if it ever came back.
            scenario.onActivity { activity ->
                tabsOf(activity).add(
                    DocTab(
                        id = 999L,
                        uri = null,
                        assetName = "welcome.md",
                        name = "テストタブ",
                        html = null,
                        toc = emptyList(),
                        scrollY = 0,
                        searchQuery = "",
                        renderToken = 0,
                        renderedDark = false
                    )
                )
            }
            scenario.onActivity { activity ->
                activity.findViewById<View>(R.id.bottomSearchButton).performClick()
            }
            Shadows.shadowOf(Looper.getMainLooper()).idle()
            scenario.onActivity { activity ->
                assertEquals(
                    View.VISIBLE,
                    activity.findViewById<View>(R.id.searchBar).visibility
                )
                assertEquals(
                    View.GONE,
                    activity.findViewById<View>(R.id.bottomBar).visibility
                )
                assertTrue(
                    "back must be intercepted while the search field is open",
                    activity.onBackPressedDispatcher.hasEnabledCallbacks()
                )
            }

            scenario.onActivity { activity ->
                activity.onBackPressedDispatcher.onBackPressed()
            }
            Shadows.shadowOf(Looper.getMainLooper()).idle()
            scenario.onActivity { activity ->
                assertEquals(
                    View.GONE,
                    activity.findViewById<View>(R.id.searchBar).visibility
                )
                assertEquals(
                    View.VISIBLE,
                    activity.findViewById<View>(R.id.bottomBar).visibility
                )
                assertFalse(
                    "back must not stay intercepted outside the search field",
                    activity.onBackPressedDispatcher.hasEnabledCallbacks()
                )
                assertEquals(
                    "back must not close a document tab",
                    2,
                    tabsOf(activity).size
                )
            }
        }
    }

    @Test
    fun sheetLayoutsInflateWithTheirControls() {
        ActivityScenario.launch(MainActivity::class.java).use { scenario ->
            scenario.onActivity { activity ->
                val navigation = activity.layoutInflater.inflate(
                    R.layout.sheet_navigation,
                    FrameLayout(activity),
                    false
                )
                assertNotNull(navigation.findViewById<View>(R.id.navOutlineButton))
                assertNotNull(navigation.findViewById<View>(R.id.navTreeButton))
                assertNotNull(navigation.findViewById<View>(R.id.navRecentButton))
                assertNotNull(navigation.findViewById<View>(R.id.navOutlineList))
                assertNotNull(navigation.findViewById<View>(R.id.navOpenFolder))
                val filter = navigation.findViewById<View>(R.id.navFilterInput)
                assertNotNull("navigation sheet has no filter field", filter)
                assertTrue(
                    "the filter field must meet the 48dp touch target",
                    filter.layoutParams.height >= dp(activity, 48)
                )
                val clear = navigation.findViewById<View>(R.id.navFilterClear)
                assertNotNull(clear)
                assertTrue(
                    "the filter clear button must meet the 48dp touch target",
                    clear.layoutParams.height >= dp(activity, 48)
                )
                val refresh = navigation.findViewById<View>(R.id.navRefresh)
                assertNotNull(refresh)
                assertTrue(
                    "the tree refresh button must meet the 48dp touch target",
                    refresh.layoutParams.height >= dp(activity, 48)
                )

                val display = activity.layoutInflater
                    .inflate(R.layout.sheet_display_settings, null)
                assertNotNull(display.findViewById<View>(R.id.displayZoomSlider))
                assertNotNull(display.findViewById<View>(R.id.displayThemeGroup))
                assertNotNull(display.findViewById<View>(R.id.displayWordWrap))
                assertNotNull(display.findViewById<View>(R.id.displayKeepScreenOn))
                assertNotNull(display.findViewById<View>(R.id.displayHideBars))
                val chapterSwitch =
                    display.findViewById<SwitchMaterial>(R.id.displayChapterBadge)
                assertNotNull(chapterSwitch)
                val clearCache = display.findViewById<View>(R.id.displayClearCache)
                assertNotNull(clearCache)
                assertTrue(
                    "the clear-cache button must meet the 48dp touch target",
                    clearCache.layoutParams.height >= dp(activity, 48)
                )

                val tabs = activity.layoutInflater.inflate(R.layout.sheet_tabs, null)
                assertNotNull(tabs.findViewById<View>(R.id.tabsList))
                assertNotNull(tabs.findViewById<View>(R.id.tabsOpenFile))
                assertNotNull(tabs.findViewById<View>(R.id.tabsCloseOthers))
            }
        }
    }

    @Test
    fun bottomBarButtonsOpenMaterialBottomSheets() {
        ActivityScenario.launch(MainActivity::class.java).use { scenario ->
            for (buttonId in listOf(
                R.id.bottomNavButton,
                R.id.bottomDisplayButton,
                R.id.bottomTabsButton
            )) {
                scenario.onActivity { activity ->
                    activity.findViewById<View>(buttonId).performClick()
                }
                Shadows.shadowOf(Looper.getMainLooper()).idle()
                val dialog = ShadowDialog.getLatestDialog()
                assertNotNull("no sheet opened for $buttonId", dialog)
                assertTrue(
                    "sheet for $buttonId is not a Material bottom sheet",
                    dialog is BottomSheetDialog
                )
                assertTrue("sheet for $buttonId is not showing", dialog.isShowing)
                scenario.onActivity { dialog.dismiss() }
                Shadows.shadowOf(Looper.getMainLooper()).idle()
            }
        }
    }

    @Test
    fun navigationRecentSegmentShowsTheEmptyStateAndRefreshIsSafeWithoutATree() {
        ActivityScenario.launch(MainActivity::class.java).use { scenario ->
            scenario.onActivity { activity ->
                activity.findViewById<View>(R.id.bottomNavButton).performClick()
            }
            Shadows.shadowOf(Looper.getMainLooper()).idle()

            val dialog = ShadowDialog.getLatestDialog() as BottomSheetDialog
            assertTrue(dialog.isShowing)
            scenario.onActivity {
                dialog.findViewById<View>(R.id.navRecentButton)!!.performClick()
            }
            Shadows.shadowOf(Looper.getMainLooper()).idle()

            scenario.onActivity { activity ->
                val hint = dialog.findViewById<TextView>(R.id.navHint)
                assertNotNull(hint)
                assertEquals(
                    "empty recent list should explain itself",
                    activity.getString(R.string.recent_empty),
                    hint!!.text.toString()
                )
            }

            // With no tree selected the refresh button must not crash; it only
            // clears the (empty) cache and rebuilds an empty adapter.
            scenario.onActivity {
                dialog.findViewById<View>(R.id.navRefresh)!!.performClick()
            }
            Shadows.shadowOf(Looper.getMainLooper()).idle()
            assertTrue(dialog.isShowing)
            scenario.onActivity { dialog.dismiss() }
        }
    }

    @Test
    fun navigationFilterNarrowsTheOutlineAndReportsNoMatch() {
        ActivityScenario.launch(MainActivity::class.java).use { scenario ->
            scenario.onActivity { activity ->
                tabsOf(activity)[0].toc = listOf(
                    TocItem(level = 1, text = "概要", slug = "概要"),
                    TocItem(level = 2, text = "使い方", slug = "使い方")
                )
                activity.findViewById<View>(R.id.bottomNavButton).performClick()
            }
            Shadows.shadowOf(Looper.getMainLooper()).idle()
            val dialog = ShadowDialog.getLatestDialog() as BottomSheetDialog
            val input = dialog.findViewById<EditText>(R.id.navFilterInput)
            val list = dialog.findViewById<RecyclerView>(R.id.navOutlineList)
            val hint = dialog.findViewById<TextView>(R.id.navHint)
            assertNotNull(input)
            assertNotNull(list)
            assertNotNull(hint)

            scenario.onActivity { input!!.setText("概要") }
            scenario.onActivity {
                assertEquals(
                    "filter must narrow the outline to matching headings",
                    1,
                    list!!.adapter!!.itemCount
                )
            }

            scenario.onActivity { input!!.setText("一致しない") }
            scenario.onActivity {
                assertEquals(0, list!!.adapter!!.itemCount)
                assertEquals(
                    "an empty filtered list must say so",
                    hint!!.context.getString(R.string.nav_no_match),
                    hint.text.toString()
                )
            }

            scenario.onActivity { input!!.setText("") }
            scenario.onActivity {
                assertEquals(2, list!!.adapter!!.itemCount)
                assertEquals(
                    hint!!.context.getString(R.string.outline_hint),
                    hint.text.toString()
                )
            }
            scenario.onActivity { dialog.dismiss() }
        }
    }

    @Test
    fun chapterBadgeToggleIsPersistedFromTheDisplaySheet() {
        ActivityScenario.launch(MainActivity::class.java).use { scenario ->
            scenario.onActivity { activity ->
                activity.findViewById<View>(R.id.bottomDisplayButton).performClick()
            }
            Shadows.shadowOf(Looper.getMainLooper()).idle()
            val dialog = ShadowDialog.getLatestDialog() as BottomSheetDialog
            val switch = dialog.findViewById<SwitchMaterial>(R.id.displayChapterBadge)
            assertNotNull("display sheet has no chapter badge switch", switch)
            assertTrue("chapter badge should start enabled", switch!!.isChecked)
            try {
                scenario.onActivity { switch.performClick() }
                Shadows.shadowOf(Looper.getMainLooper()).idle()
                scenario.onActivity { activity ->
                    val prefs = activity.getSharedPreferences("qmdv_settings", Context.MODE_PRIVATE)
                    assertFalse(
                        "turning the chapter badge off must be persisted",
                        prefs.getBoolean("chapter_badge", true)
                    )
                }
            } finally {
                scenario.onActivity {
                    it.getSharedPreferences("qmdv_settings", Context.MODE_PRIVATE)
                        .edit()
                        .putBoolean("chapter_badge", true)
                        .apply()
                }
            }
            scenario.onActivity { dialog.dismiss() }
        }
    }

    @Test
    fun restoredTabsRequireAPersistedSafGrant() {
        val context = ApplicationProvider.getApplicationContext<Context>()
        val file = File(context.filesDir, SessionStore.FILE_NAME)
        file.writeText(
            SessionStore.encode(
                SessionState(
                    tabs = listOf(
                        SavedTab("content://qmdv/doc/ghost.md", "ghost.md", 0)
                    )
                )
            )
        )
        try {
            ActivityScenario.launch(MainActivity::class.java).use { scenario ->
                scenario.onActivity { activity ->
                    val tabs = tabsOf(activity)
                    assertEquals(
                        "a tab without a persisted SAF grant must not be restored",
                        1,
                        tabs.size
                    )
                    assertEquals("welcome.md", tabs[0].assetName)
                }
            }
        } finally {
            file.delete()
        }
    }

    @Test
    fun treeAndItsChildDocumentsSurviveThePersistedTreeGrant() {
        val context = ApplicationProvider.getApplicationContext<Context>()
        val tree = Uri.parse(
            "content://com.android.externalstorage.documents/tree/primary%3ADocuments"
        )
        val child = Uri.parse(
            "content://com.android.externalstorage.documents" +
                "/tree/primary%3ADocuments/document/primary%3ADocuments%2Fnote.md"
        )
        context.contentResolver.takePersistableUriPermission(
            tree,
            Intent.FLAG_GRANT_READ_URI_PERMISSION
        )
        try {
            ActivityScenario.launch(MainActivity::class.java).use { scenario ->
                scenario.onActivity { activity ->
                    // A document inside the granted tree inherits its access.
                    val hasPersistedRead = MainActivity::class.java
                        .getDeclaredMethod("hasPersistedRead", Uri::class.java)
                    hasPersistedRead.isAccessible = true
                    assertEquals(true, hasPersistedRead.invoke(activity, child))

                    // The DocumentFile's URI is a document URI, not the raw tree
                    // URI; verifyTreeAccess must still keep it.
                    val rootField = MainActivity::class.java
                        .getDeclaredField("treeRoot")
                    rootField.isAccessible = true
                    val treeUriField = MainActivity::class.java
                        .getDeclaredField("treeRootUri")
                    treeUriField.isAccessible = true
                    rootField.set(activity, DocumentFile.fromTreeUri(activity, tree))
                    treeUriField.set(activity, tree)

                    val verify = MainActivity::class.java
                        .getDeclaredMethod("verifyTreeAccess")
                    verify.isAccessible = true
                    verify.invoke(activity)

                    assertNotNull(
                        "a persisted tree grant must keep the SAF tree",
                        rootField.get(activity)
                    )
                    assertEquals(tree, treeUriField.get(activity))
                }
            }
        } finally {
            runCatching {
                context.contentResolver.releasePersistableUriPermission(
                    tree,
                    Intent.FLAG_GRANT_READ_URI_PERMISSION
                )
            }
        }
    }

    @Test
    fun cachedHtmlRethemingAndMarkdownDetectionMatchTheRustSide() {
        ActivityScenario.launch(MainActivity::class.java).use { scenario ->
            scenario.onActivity { activity ->
                val retheme = MainActivity::class.java
                    .getDeclaredMethod("rethemeCachedHtml", String::class.java)
                retheme.isAccessible = true
                val html = "<html lang=\"ja\" data-theme=\"light\" data-wrap=\"0\">" +
                    "<style>html[data-theme=\"light\"] .x{color:red}</style></html>"
                val themed = retheme.invoke(activity, html) as String
                val themeMethod = MainActivity::class.java
                    .getDeclaredMethod("jsThemeName")
                themeMethod.isAccessible = true
                val theme = themeMethod.invoke(activity)
                assertTrue(
                    "the root theme must be rewritten: $themed",
                    themed.contains("data-theme=\"$theme\"")
                )
                assertTrue(
                    "CSS palette selectors must not be rewritten: $themed",
                    themed.contains("html[data-theme=\"light\"] .x")
                )

                // Same-theme cached HTML is returned by reference (no copy).
                val alreadyThemed = "<html lang=\"ja\" data-theme=\"$theme\">x</html>"
                assertSame(
                    "already-themed cached HTML must not be copied",
                    alreadyThemed,
                    retheme.invoke(activity, alreadyThemed)
                )
                val otherTheme = if (theme == "light") "dark" else "light"
                val needsRetheme = "<html data-theme=\"$otherTheme\">x</html>"
                assertTrue(
                    "a different theme must still be rewritten",
                    (retheme.invoke(activity, needsRetheme) as String)
                        .contains("data-theme=\"$theme\"")
                )

                val isMarkdown = MainActivity::class.java
                    .getDeclaredMethod("isMarkdownName", String::class.java)
                isMarkdown.isAccessible = true
                assertEquals(false, isMarkdown.invoke(activity, ".md"))
                assertEquals(false, isMarkdown.invoke(activity, "README"))
                assertEquals(true, isMarkdown.invoke(activity, "README.md"))
            }
        }
    }

    @Test
    fun jsHeadingResultIsParsedAsAnOptionalSlug() {
        ActivityScenario.launch(MainActivity::class.java).use { scenario ->
            scenario.onActivity { activity ->
                val method = MainActivity::class.java
                    .getDeclaredMethod("parseJsString", String::class.java)
                method.isAccessible = true
                assertEquals(
                    "概要",
                    method.invoke(activity, "\"概要\"")
                )
                assertNull(method.invoke(activity, "null"))
                assertNull(method.invoke(activity, "\"\""))
                assertNull(method.invoke(activity, ""))
                assertNull(method.invoke(activity, null))
            }
        }
    }

    @Suppress("UNCHECKED_CAST")
    private fun tabsOf(activity: MainActivity): MutableList<DocTab> {
        val field = MainActivity::class.java.getDeclaredField("tabs")
        field.isAccessible = true
        return field.get(activity) as MutableList<DocTab>
    }
}
