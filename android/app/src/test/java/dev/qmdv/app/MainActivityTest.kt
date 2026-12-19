package dev.qmdv.app

import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Looper
import android.view.View
import android.view.ViewGroup
import android.webkit.WebView
import android.widget.EditText
import android.widget.FrameLayout
import android.widget.ProgressBar
import android.widget.TextView
import androidx.documentfile.provider.DocumentFile
import androidx.core.content.ContextCompat
import androidx.recyclerview.widget.RecyclerView
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import com.google.android.material.bottomsheet.BottomSheetDialog
import com.google.android.material.button.MaterialButtonToggleGroup
import com.google.android.material.snackbar.Snackbar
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
import java.io.ByteArrayInputStream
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
    fun webViewDoesNotBlockLocalAppAssetsImages() {
        ActivityScenario.launch(MainActivity::class.java).use { scenario ->
            scenario.onActivity { activity ->
                val webView = activity.findViewById<WebView>(R.id.webView)
                assertFalse(
                    "blockNetworkImage also blocks appassets local-media images before interception",
                    webView.settings.blockNetworkImage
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
                    R.id.bottomRecentButton,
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
                assertNotNull(display.findViewById<View>(R.id.displayPageWidthGroup))
                assertNotNull(display.findViewById<View>(R.id.displayPageWidthAuto))
                assertNotNull(display.findViewById<View>(R.id.displayPageWidthReadable))
                assertNotNull(display.findViewById<View>(R.id.displayPageWidthFixed))
                assertNotNull(display.findViewById<View>(R.id.displayHardBreaks))
                assertNotNull(display.findViewById<View>(R.id.displayWordWrap))
                assertNotNull(display.findViewById<View>(R.id.displayKeepScreenOn))
                assertNotNull(display.findViewById<View>(R.id.displayHideBars))
                assertNotNull(display.findViewById<View>(R.id.displayShowHiddenFiles))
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
    fun pageWidthAndHardBreaksDefaultToAutoAndOff() {
        val context = ApplicationProvider.getApplicationContext<Context>()
        val prefs = context.getSharedPreferences("qmdv_settings", Context.MODE_PRIVATE)
        prefs.edit().remove("page_width").remove("hard_breaks").commit()
        ActivityScenario.launch(MainActivity::class.java).use { scenario ->
            scenario.onActivity { activity ->
                val widthField = MainActivity::class.java.getDeclaredField("pageWidth")
                widthField.isAccessible = true
                assertEquals("auto", widthField.get(activity))
                val breaksField = MainActivity::class.java.getDeclaredField("hardBreaks")
                breaksField.isAccessible = true
                assertEquals(false, breaksField.get(activity))
            }
        }
    }

    @Test
    fun pageWidthAndHardBreaksTogglesPersistFromTheDisplaySheet() {
        val context = ApplicationProvider.getApplicationContext<Context>()
        val prefs = context.getSharedPreferences("qmdv_settings", Context.MODE_PRIVATE)
        prefs.edit().remove("page_width").remove("hard_breaks").commit()
        ActivityScenario.launch(MainActivity::class.java).use { scenario ->
            scenario.onActivity { activity ->
                activity.findViewById<View>(R.id.bottomDisplayButton).performClick()
            }
            Shadows.shadowOf(Looper.getMainLooper()).idle()
            val dialog = ShadowDialog.getLatestDialog() as BottomSheetDialog
            val group = dialog.findViewById<MaterialButtonToggleGroup>(R.id.displayPageWidthGroup)
            assertNotNull("display sheet has no page width toggle group", group)
            assertEquals(R.id.displayPageWidthAuto, group!!.checkedButtonId)

            val breaksSwitch = dialog.findViewById<SwitchMaterial>(R.id.displayHardBreaks)
            assertNotNull("display sheet has no hard breaks switch", breaksSwitch)
            assertFalse("hard breaks should start disabled", breaksSwitch!!.isChecked)
            assertEquals("単一改行で改行する", breaksSwitch.text.toString())

            try {
                scenario.onActivity {
                    dialog.findViewById<View>(R.id.displayPageWidthReadable)!!.performClick()
                }
                Shadows.shadowOf(Looper.getMainLooper()).idle()
                scenario.onActivity { activity ->
                    val saved = activity.getSharedPreferences("qmdv_settings", Context.MODE_PRIVATE)
                    assertEquals("readable", saved.getString("page_width", null))
                    val widthField = MainActivity::class.java.getDeclaredField("pageWidth")
                    widthField.isAccessible = true
                    assertEquals("readable", widthField.get(activity))
                }
                scenario.onActivity {
                    dialog.findViewById<View>(R.id.displayPageWidthAuto)!!.performClick()
                }
                Shadows.shadowOf(Looper.getMainLooper()).idle()
                scenario.onActivity { activity ->
                    val saved = activity.getSharedPreferences("qmdv_settings", Context.MODE_PRIVATE)
                    assertEquals("auto", saved.getString("page_width", null))
                }
                scenario.onActivity {
                    dialog.findViewById<View>(R.id.displayPageWidthFixed)!!.performClick()
                }
                Shadows.shadowOf(Looper.getMainLooper()).idle()
                scenario.onActivity { activity ->
                    val saved = activity.getSharedPreferences("qmdv_settings", Context.MODE_PRIVATE)
                    assertEquals("fixed", saved.getString("page_width", null))
                    val widthField = MainActivity::class.java.getDeclaredField("pageWidth")
                    widthField.isAccessible = true
                    assertEquals("fixed", widthField.get(activity))
                }
                scenario.onActivity { breaksSwitch.performClick() }
                Shadows.shadowOf(Looper.getMainLooper()).idle()
                scenario.onActivity { activity ->
                    val saved = activity.getSharedPreferences("qmdv_settings", Context.MODE_PRIVATE)
                    assertTrue(
                        "enabling hard breaks must be persisted",
                        saved.getBoolean("hard_breaks", false)
                    )
                    val breaksField = MainActivity::class.java.getDeclaredField("hardBreaks")
                    breaksField.isAccessible = true
                    assertEquals(true, breaksField.get(activity))
                }
            } finally {
                scenario.onActivity { dialog.dismiss() }
                prefs.edit().remove("page_width").remove("hard_breaks").commit()
            }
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
    fun startupDeletesLegacyV1AndV2SessionFiles() {
        val context = ApplicationProvider.getApplicationContext<Context>()
        val legacyV1 = File(context.filesDir, "session_v1.json")
        val legacyV2 = File(context.filesDir, "session_v2.json")
        val legacyV2Tmp = File(context.filesDir, "session_v2.json.tmp")
        legacyV1.writeText(
            """{"version":1,"activeIndex":0,"tabs":[],"expandedTreeKeys":[],""" +
                """"recent":[{"uri":"content://qmdv/doc/old.md","name":"old.md","isFolder":false,"openedAtMs":1}]}"""
        )
        legacyV2.writeText(
            """{"version":2,"activeIndex":0,"tabs":[{"uri":"content://qmdv/doc/v2.md",""" +
                """"name":"v2.md","scrollY":0}],"recent":[]}"""
        )
        legacyV2Tmp.writeText("{}")
        try {
            ActivityScenario.launch(MainActivity::class.java).use { scenario ->
                scenario.onActivity { activity ->
                    assertFalse(
                        "legacy session_v1.json must be deleted on startup",
                        legacyV1.exists()
                    )
                    assertFalse(
                        "legacy session_v2.json must be deleted on startup",
                        legacyV2.exists()
                    )
                    assertFalse(
                        "legacy session_v2.json.tmp must be deleted on startup",
                        legacyV2Tmp.exists()
                    )
                    val recentField = MainActivity::class.java
                        .getDeclaredField("recentEntries")
                    recentField.isAccessible = true
                    assertTrue(
                        "legacy session files must not be imported",
                        (recentField.get(activity) as List<*>).isEmpty()
                    )
                }
            }
        } finally {
            legacyV1.delete()
            legacyV2.delete()
            legacyV2Tmp.delete()
        }
    }

    @Test
    fun startupRecreatesCorruptSessionJsonAsValidEmptyV2() {
        val context = ApplicationProvider.getApplicationContext<Context>()
        val file = File(context.filesDir, SessionStore.FILE_NAME)
        file.writeText("{not valid json")
        try {
            ActivityScenario.launch(MainActivity::class.java).use { scenario ->
                scenario.onActivity { activity ->
                    assertTrue("corrupt session.json must be recreated", file.isFile)
                    val raw = file.readText(Charsets.UTF_8)
                    val json = org.json.JSONObject(raw)
                    assertEquals(SessionStore.VERSION, json.getInt("version"))
                    assertEquals(SessionState(), SessionStore.decodeStrict(raw))
                    assertEquals(1, tabsOf(activity).size)
                    assertEquals("welcome.md", tabsOf(activity)[0].assetName)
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
    fun lightThemePaletteIsUnifiedAcrossResourcesAndStaticPages() {
        val context = ApplicationProvider.getApplicationContext<Context>()
        val expected = mapOf(
            R.color.qmdv_surface to 0xFFF6F7F9.toInt(),
            R.color.qmdv_surface_alt to 0xFFECEFF3.toInt(),
            R.color.qmdv_border to 0xFFC8D0DA.toInt(),
            R.color.qmdv_text to 0xFF24292F.toInt(),
            R.color.qmdv_muted to 0xFF57606A.toInt(),
            R.color.qmdv_accent to 0xFF0969DA.toInt(),
            R.color.qmdv_light_surface to 0xFFF6F7F9.toInt(),
            R.color.qmdv_light_surface_alt to 0xFFECEFF3.toInt(),
            R.color.qmdv_light_border to 0xFFC8D0DA.toInt(),
            R.color.qmdv_light_text to 0xFF24292F.toInt(),
            R.color.qmdv_light_muted to 0xFF57606A.toInt(),
            R.color.qmdv_light_accent to 0xFF0969DA.toInt()
        )
        for ((id, argb) in expected) {
            assertEquals(
                "unexpected color for resource ${context.resources.getResourceEntryName(id)}",
                argb,
                ContextCompat.getColor(context, id)
            )
        }
        ActivityScenario.launch(MainActivity::class.java).use { scenario ->
            scenario.onActivity { activity ->
                val vars = MainActivity::class.java
                    .getDeclaredMethod("pageStyleVars")
                vars.isAccessible = true
                val css = vars.invoke(activity) as String
                for (needle in listOf(
                    "--bg:#f6f7f9",
                    "--fg:#24292f",
                    "--muted:#57606a",
                    "--code-bg:#eceff3",
                    "--border:#c8d0da",
                    "--link:#0969da",
                    "--inline-code-bg:rgba(140,149,159,0.22)",
                    "--bg:#0d1117",
                    "--bg:#000000"
                )) {
                    assertTrue("missing $needle in $css", css.contains(needle))
                }
                assertFalse("blinding white light bg returned: $css", css.contains("--bg:#ffffff"))
            }
        }
    }

    @Test
    fun hiddenFilesSwitchIsPersistedAndDefaultsToShown() {
        ActivityScenario.launch(MainActivity::class.java).use { scenario ->
            val prefs = ApplicationProvider.getApplicationContext<Context>()
                .getSharedPreferences("qmdv_settings", Context.MODE_PRIVATE)
            prefs.edit().remove("show_hidden_files").apply()
            scenario.onActivity { activity ->
                activity.findViewById<View>(R.id.bottomDisplayButton).performClick()
            }
            Shadows.shadowOf(Looper.getMainLooper()).idle()
            val dialog = ShadowDialog.getLatestDialog() as BottomSheetDialog
            val switch = dialog.findViewById<SwitchMaterial>(R.id.displayShowHiddenFiles)
            assertNotNull("display sheet has no hidden-files switch", switch)
            assertTrue("hidden files should default to shown", switch!!.isChecked)
            assertEquals("隠しファイルを表示", switch.text.toString())
            try {
                scenario.onActivity { switch.performClick() }
                Shadows.shadowOf(Looper.getMainLooper()).idle()
                scenario.onActivity { activity ->
                    val saved = activity.getSharedPreferences("qmdv_settings", Context.MODE_PRIVATE)
                    assertFalse(
                        "turning hidden files off must be persisted",
                        saved.getBoolean("show_hidden_files", true)
                    )
                    val field = MainActivity::class.java.getDeclaredField("showHiddenFiles")
                    field.isAccessible = true
                    assertEquals(false, field.get(activity))
                }
                scenario.onActivity { switch.performClick() }
                Shadows.shadowOf(Looper.getMainLooper()).idle()
                scenario.onActivity { activity ->
                    val saved = activity.getSharedPreferences("qmdv_settings", Context.MODE_PRIVATE)
                    assertTrue(
                        "turning hidden files on must be persisted",
                        saved.getBoolean("show_hidden_files", false)
                    )
                }
            } finally {
                scenario.onActivity { dialog.dismiss() }
                prefs.edit().putBoolean("show_hidden_files", true).apply()
            }
        }
    }

    @Test
    fun recentBottomButtonOpensTheRecentListInOneTap() {
        ActivityScenario.launch(MainActivity::class.java).use { scenario ->
            scenario.onActivity { activity ->
                val button = activity.findViewById<TextView>(R.id.bottomRecentButton)
                assertNotNull("direct recent bottom button is missing", button)
                assertEquals("最近", button.text.toString())
                button.performClick()
            }
            Shadows.shadowOf(Looper.getMainLooper()).idle()
            val dialog = ShadowDialog.getLatestDialog() as BottomSheetDialog
            assertTrue("recent sheet did not open", dialog.isShowing)
            scenario.onActivity {
                val recentList = dialog.findViewById<RecyclerView>(R.id.navRecentList)
                val treeList = dialog.findViewById<RecyclerView>(R.id.navTreeList)
                assertEquals(View.VISIBLE, recentList!!.visibility)
                assertEquals(View.GONE, treeList!!.visibility)
                val modeField = MainActivity::class.java.getDeclaredField("navMode")
                modeField.isAccessible = true
                assertEquals(DrawerMode.RECENT, modeField.get(it))
            }
            scenario.onActivity { dialog.dismiss() }
        }
    }

    @Test
    fun recordRecentStoresParentDirectoryFromSafUri() {
        ActivityScenario.launch(MainActivity::class.java).use { scenario ->
            scenario.onActivity { activity ->
                val method = MainActivity::class.java.getDeclaredMethod(
                    "recordRecent",
                    Uri::class.java,
                    String::class.java,
                    Boolean::class.javaPrimitiveType,
                    String::class.java
                )
                method.isAccessible = true
                val uri = Uri.parse(
                    "content://com.android.externalstorage.documents" +
                        "/tree/primary%3ADocuments/document/" +
                        "primary%3ADocuments%2Fnotes%2Freadme.md"
                )
                method.invoke(activity, uri, "readme.md", false, "")
                val field = MainActivity::class.java.getDeclaredField("recentEntries")
                field.isAccessible = true
                @Suppress("UNCHECKED_CAST")
                val entries = field.get(activity) as List<SavedRecent>
                assertEquals("notes", entries.first().parentDir)
                assertEquals("readme.md", entries.first().name)
            }
        }
    }

    @Test
    fun imageIntentFiltersAreRegisteredForSupportedTypes() {
        val context = ApplicationProvider.getApplicationContext<Context>()
        for (mime in SUPPORTED_IMAGE_MIMES) {
            val intent = Intent(Intent.ACTION_VIEW).apply {
                setDataAndType(Uri.parse("content://qmdv/doc/picture"), mime)
            }
            val resolved = context.packageManager.queryIntentActivities(intent, 0)
            assertTrue(
                "no activity handles $mime",
                resolved.any { it.activityInfo.name.endsWith("MainActivity") }
            )
        }
    }

    @Test
    fun imageIntentFiltersAcceptOctetStreamByExtensionIncludingMixedCase() {
        val context = ApplicationProvider.getApplicationContext<Context>()
        for (path in listOf(
            "content://qmdv/doc/picture.png",
            "content://qmdv/doc/picture.Png",
            "content://qmdv/doc/picture.PNG",
            "content://qmdv/doc/photo.jpg",
            "content://qmdv/doc/photo.Jpg",
            "content://qmdv/doc/photo.JPG",
            "content://qmdv/doc/photo.jpeg",
            "content://qmdv/doc/photo.Jpeg",
            "content://qmdv/doc/photo.JPEG",
            "content://qmdv/doc/scan.v2.Png",
            "content://qmdv/doc/scan.v2.Jpg",
            "content://qmdv/doc/scan.v2.Jpeg",
            "content://qmdv/doc/anim.webp",
            "content://qmdv/doc/anim.Webp",
            "content://qmdv/doc/anim.GIF",
            "content://qmdv/doc/anim.Gif",
            "content://qmdv/doc/scan.v2.Webp",
            "content://qmdv/doc/scan.v2.Gif",
            "content://qmdv/doc/diagram.svg",
            "content://qmdv/doc/diagram.Svg",
            "content://qmdv/doc/diagram.SVG",
            "content://qmdv/doc/scan.v2.Svg",
            "content://qmdv/doc/scan.v2.Bmp",
            "content://qmdv/doc/scan.v2.Ico",
            "content://qmdv/doc/scan.v2.Tif",
            "content://qmdv/doc/scan.v2.Tiff",
            "content://qmdv/doc/scan.v2.Avif",
            "content://qmdv/doc/scan.v2.Heic",
            "content://qmdv/doc/scan.v2.Heif",
            "content://qmdv/doc/scan.v2.Jfif",
            "content://qmdv/doc/scan.v2.Apng",
            "content://qmdv/doc/icon.ico",
            "content://qmdv/doc/image.tiff",
            "content://qmdv/doc/image.avif",
            "content://qmdv/doc/image.heic",
            "content://qmdv/doc/image.heif",
            "content://qmdv/doc/image.JFIF",
            "content://qmdv/doc/image.APNG"
        )) {
            val intent = Intent(Intent.ACTION_VIEW).apply {
                setDataAndType(Uri.parse(path), "application/octet-stream")
            }
            val resolved = context.packageManager.queryIntentActivities(intent, 0)
            assertTrue(
                "octet-stream image URI not handled: $path",
                resolved.any { it.activityInfo.name.endsWith("MainActivity") }
            )
        }
    }

    @Test
    fun syncPinnedLocalMediaPinsRegisteredTokensNotLiteralHtmlText() {
        ActivityScenario.launch(MainActivity::class.java).use { scenario ->
            scenario.onActivity { activity ->
                val storeField = MainActivity::class.java.getDeclaredField("localMediaStore")
                storeField.isAccessible = true
                val store = storeField.get(activity) as LocalMediaStore
                val literal = store.register(Uri.parse("content://qmdv/doc/literal.png"), "image/png")
                val actual = store.register(Uri.parse("content://qmdv/doc/actual.png"), "image/png")
                val tabs = tabsOf(activity)
                val literalTab = DocTab(
                    id = 9201L,
                    uri = null,
                    assetName = null,
                    name = "literal",
                    html = "<p>literal text /local-media/$literal</p>",
                    toc = emptyList(),
                    scrollY = 0,
                    searchQuery = "",
                    renderToken = 0,
                    renderedDark = false
                )
                val actualTab = DocTab(
                    id = 9202L,
                    uri = null,
                    assetName = null,
                    name = "actual",
                    html = "<img src=\"https://appassets.androidplatform.net/local-media/$actual\">",
                    toc = emptyList(),
                    scrollY = 0,
                    searchQuery = "",
                    renderToken = 0,
                    renderedDark = false,
                    localMediaTokens = setOf(actual)
                )
                tabs.add(literalTab)
                tabs.add(actualTab)
                val sync = MainActivity::class.java.getDeclaredMethod("syncPinnedLocalMedia")
                sync.isAccessible = true
                sync.invoke(activity)

                // Churn the store past its LRU capacity: the token present only
                // as plain HTML text must be evicted, the registered one pinned.
                for (i in 0 until 300) {
                    store.register(Uri.parse("content://qmdv/doc/churn$i.png"), "image/png")
                }
                assertNull(
                    "literal /local-media/ text in HTML must not pin a token",
                    store.get(literal)
                )
                assertNotNull(
                    "registered tab localMediaTokens must stay pinned",
                    store.get(actual)
                )
            }
        }
    }

    @Test
    fun standaloneImageTabStreamsThroughTheLocalMediaHandler() {
        val context = ApplicationProvider.getApplicationContext<Context>()
        val png = android.util.Base64.decode(
            "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==",
            android.util.Base64.DEFAULT
        )
        val uri = Uri.parse("content://qmdv.image.test/document/tiny.png")
        Shadows.shadowOf(context.contentResolver)
            .registerInputStreamSupplier(uri) { ByteArrayInputStream(png) }
        ActivityScenario.launch(MainActivity::class.java).use { scenario ->
            scenario.onActivity { activity ->
                val tab = DocTab(
                    id = 4242L,
                    uri = uri,
                    assetName = null,
                    name = "tiny.png",
                    html = null,
                    toc = emptyList(),
                    scrollY = 0,
                    searchQuery = "",
                    renderToken = 0,
                    renderedDark = false
                )
                val detect = MainActivity::class.java.getDeclaredMethod(
                    "detectImageMime",
                    DocTab::class.java,
                    String::class.java
                )
                detect.isAccessible = true
                assertEquals("image/png", detect.invoke(activity, tab, "tiny.png"))

                val render = MainActivity::class.java.getDeclaredMethod(
                    "renderImageTab",
                    DocTab::class.java,
                    String::class.java,
                    String::class.java,
                    String::class.java
                )
                render.isAccessible = true
                val html = render.invoke(activity, tab, "tiny.png", "image/png", "light") as String
                assertTrue(html, html.contains("qmdv-image-viewer-stage"))
                assertTrue(html, html.contains("tiny.png"))
                val token = Regex("/local-media/(m[0-9]+)").find(html)!!.groupValues[1]

                val getter = MainActivity::class.java.getDeclaredMethod("getAssetLoader")
                getter.isAccessible = true
                val loader = getter.invoke(activity) as androidx.webkit.WebViewAssetLoader
                val response = loader.shouldInterceptRequest(
                    Uri.parse("https://appassets.androidplatform.net/local-media/$token")
                )
                assertNotNull("registered local-media token was not served", response)
                assertEquals("image/png", response!!.mimeType)
                assertTrue(response.data.readBytes().contentEquals(png))
                assertNull(
                    "unknown local-media tokens must not resolve",
                    loader.shouldInterceptRequest(
                        Uri.parse("https://appassets.androidplatform.net/local-media/missing")
                    )
                )
            }
        }
    }

    @Test
    fun localMediaHandlerStreamsExtendedNativeFormatsAndRejectsUndecodableTranscode() {
        val context = ApplicationProvider.getApplicationContext<Context>()
        val bmpBytes = byteArrayOf('B'.code.toByte(), 'M'.code.toByte(), 0, 0, 0, 0, 0, 0)
        val bmpUri = Uri.parse("content://qmdv.image.test/document/pic.bmp")
        Shadows.shadowOf(context.contentResolver)
            .registerInputStreamSupplier(bmpUri) { ByteArrayInputStream(bmpBytes) }
        val badUri = Uri.parse("content://qmdv.image.test/document/broken.heic")
        Shadows.shadowOf(context.contentResolver)
            .registerInputStreamSupplier(badUri) {
                ByteArrayInputStream("not an image".toByteArray())
            }
        ActivityScenario.launch(MainActivity::class.java).use { scenario ->
            scenario.onActivity { activity ->
                val storeField = MainActivity::class.java.getDeclaredField("localMediaStore")
                storeField.isAccessible = true
                val store = storeField.get(activity) as LocalMediaStore
                val getter = MainActivity::class.java.getDeclaredMethod("getAssetLoader")
                getter.isAccessible = true
                val loader = getter.invoke(activity) as androidx.webkit.WebViewAssetLoader

                val bmpToken = store.register(bmpUri, "image/bmp")
                val bmpResponse = loader.shouldInterceptRequest(
                    Uri.parse("https://appassets.androidplatform.net/local-media/$bmpToken")
                )
                assertNotNull("native BMP must stream", bmpResponse)
                assertEquals("image/bmp", bmpResponse!!.mimeType)
                assertEquals(200, bmpResponse.statusCode)
                assertTrue(bmpResponse.data.readBytes().contentEquals(bmpBytes))

                val heicToken = store.register(badUri, "image/heic")
                val heicResponse = loader.shouldInterceptRequest(
                    Uri.parse("https://appassets.androidplatform.net/local-media/$heicToken")
                )
                assertNotNull("known undecodable token must return an error response", heicResponse)
                assertTrue(
                    "expected 415/404 but was ${heicResponse!!.statusCode}",
                    heicResponse.statusCode == 415 || heicResponse.statusCode == 404
                )
            }
        }
    }

    @Test
    fun remoteMediaHandlerReturns415WhenNonNativeTranscodeFails() {
        ActivityScenario.launch(MainActivity::class.java).use { scenario ->
            scenario.onActivity { activity ->
                val loaderField = MainActivity::class.java
                    .getDeclaredField("remoteImageLoader")
                loaderField.isAccessible = true
                loaderField.set(
                    activity,
                    RemoteImageLoader(
                        fetch = { RemoteImage("not an image".toByteArray(), "image/heic") },
                        cache = RemoteImageCache()
                    )
                )
                val storeField = MainActivity::class.java
                    .getDeclaredField("remoteMediaStore")
                storeField.isAccessible = true
                val store = storeField.get(activity) as RemoteMediaStore
                val token = store.register("https://example.com/pic.heic")
                assertNotNull(token)
                val getter = MainActivity::class.java.getDeclaredMethod("getAssetLoader")
                getter.isAccessible = true
                val assetLoader = getter.invoke(activity) as androidx.webkit.WebViewAssetLoader
                val response = assetLoader.shouldInterceptRequest(
                    Uri.parse(
                        "https://appassets.androidplatform.net/remote-media/$token"
                    )
                )
                assertNotNull("known undecodable remote token must return an error response", response)
                assertTrue(
                    "expected 415/404 but was ${response!!.statusCode}",
                    response.statusCode == 415 || response.statusCode == 404
                )
            }
        }
    }

    @Test
    fun standaloneImageWithExcessiveSvgDimensionsShowsErrorPageWithoutToken() {
        val context = ApplicationProvider.getApplicationContext<Context>()
        val svg = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"99999\" height=\"10\"></svg>"
        val uri = Uri.parse("content://qmdv.image.test/document/huge.svg")
        Shadows.shadowOf(context.contentResolver)
            .registerInputStreamSupplier(uri) { ByteArrayInputStream(svg.toByteArray(Charsets.UTF_8)) }
        ActivityScenario.launch(MainActivity::class.java).use { scenario ->
            scenario.onActivity { activity ->
                val tab = DocTab(
                    id = 4343L,
                    uri = uri,
                    assetName = null,
                    name = "huge.svg",
                    html = null,
                    toc = emptyList(),
                    scrollY = 0,
                    searchQuery = "",
                    renderToken = 0,
                    renderedDark = false
                )
                val render = MainActivity::class.java.getDeclaredMethod(
                    "renderImageTab",
                    DocTab::class.java,
                    String::class.java,
                    String::class.java,
                    String::class.java
                )
                render.isAccessible = true
                val html = render.invoke(
                    activity,
                    tab,
                    "huge.svg",
                    "image/svg+xml",
                    "light"
                ) as String
                assertTrue(html, html.contains("表示できませんでした"))
                assertTrue(html, html.contains("解像度が大きすぎます"))
                assertFalse(html, html.contains("qmdv-image-viewer-stage"))
                assertFalse(html, html.contains("/local-media/"))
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

    @Test
    fun sameTreeDocumentRequiresMatchingAuthorityAndTreeId() {
        ActivityScenario.launch(MainActivity::class.java).use { scenario ->
            scenario.onActivity { activity ->
                val tree = Uri.parse("content://com.a.documents/tree/primary%3ADocuments")
                val root = DocumentFile.fromTreeUri(activity, tree)
                assertNotNull("test tree root could not be built", root)
                val sameAuthorityDoc = Uri.parse(
                    "content://com.a.documents/tree/primary%3ADocuments" +
                        "/document/primary%3ADocuments%2Fnotes%2Fa.md"
                )
                val otherAuthorityDoc = Uri.parse(
                    "content://com.b.documents/tree/primary%3ADocuments" +
                        "/document/primary%3ADocuments%2Fnotes%2Fa.md"
                )
                val otherTreeDoc = Uri.parse(
                    "content://com.a.documents/tree/primary%3AOther" +
                        "/document/primary%3AOther%2Fa.md"
                )
                val sameTree = MainActivity::class.java.getDeclaredMethod(
                    "sameTreeDocument",
                    Uri::class.java,
                    DocumentFile::class.java
                )
                sameTree.isAccessible = true
                assertEquals(true, sameTree.invoke(activity, sameAuthorityDoc, root))
                assertEquals(
                    "same tree id under another provider authority must not match",
                    false,
                    sameTree.invoke(activity, otherAuthorityDoc, root)
                )
                assertEquals(false, sameTree.invoke(activity, otherTreeDoc, root))
            }
        }
    }

    @Test
    fun clearCachesInvalidatesInFlightRendersAndLocalMediaTokens() {
        ActivityScenario.launch(MainActivity::class.java).use { scenario ->
            scenario.onActivity { activity ->
                val tabs = tabsOf(activity)
                val background = DocTab(
                    id = 9100L,
                    uri = Uri.parse("content://qmdv/doc/background.md"),
                    assetName = null,
                    name = "background.md",
                    html = "<p>stale</p>",
                    toc = emptyList(),
                    scrollY = 0,
                    searchQuery = "",
                    renderToken = 7,
                    renderedDark = false
                )
                tabs.add(background)
                val storeField = MainActivity::class.java.getDeclaredField("localMediaStore")
                storeField.isAccessible = true
                val store = storeField.get(activity) as LocalMediaStore
                val token = store.register(
                    Uri.parse("content://qmdv/doc/pic.png"),
                    "image/png",
                    reserve = true
                )
                background.html =
                    "<img class=\"qmdv-md-img\" data-src=\"pic.png\" " +
                    "src=\"https://appassets.androidplatform.net/local-media/$token\">"
                val generationField =
                    MainActivity::class.java.getDeclaredField("cacheGeneration")
                generationField.isAccessible = true
                val generationBefore = generationField.getInt(activity)
                val clearCaches = MainActivity::class.java.getDeclaredMethod("clearCaches")
                clearCaches.isAccessible = true
                clearCaches.invoke(activity)

                assertEquals(generationBefore + 1, generationField.getInt(activity))
                assertTrue(
                    "clearCaches must advance every tab's renderToken",
                    background.renderToken > 7
                )
                assertNull("stale cached HTML must be dropped", background.html)
                assertNull(
                    "cleared local-media tokens must no longer resolve",
                    store.get(token)
                )
                assertEquals(0, store.size())
                val displayedHtml = MainActivity::class.java.getDeclaredField("displayedHtml")
                displayedHtml.isAccessible = true
                assertNull(displayedHtml.get(activity))
            }
        }
    }

    @Test
    fun guardedWelcomeAssetShowsASafeErrorPageAcrossRecreationsUntilReloaded() {
        val context = ApplicationProvider.getApplicationContext<Context>()
        val prefs = context.getSharedPreferences("qmdv_crash_guard", Context.MODE_PRIVATE)
        prefs.edit()
            .clear()
            .putString(RenderCrashGuard.KEY_URI, "asset:welcome.md")
            .putLong(RenderCrashGuard.KEY_AT_MS, System.currentTimeMillis())
            .commit()
        try {
            // Two separate launches simulate consecutive Activity recreations:
            // both must show the safe error page and neither may consume the guard.
            repeat(2) { launch ->
                ActivityScenario.launch(MainActivity::class.java).use { scenario ->
                    scenario.onActivity { activity ->
                        val tabs = tabsOf(activity)
                        assertEquals(1, tabs.size)
                        assertEquals("welcome.md", tabs[0].assetName)
                        val html = tabs[0].html
                        assertNotNull("guarded welcome tab must not re-render", html)
                        assertTrue(
                            "launch #$launch: welcome guard error page missing: $html",
                            html!!.contains("前回の表示で問題が発生したため")
                        )
                        assertTrue(
                            "crash guard must survive recreation #$launch",
                            RenderCrashGuard(prefs).isGuarded("asset:welcome.md")
                        )
                    }
                }
            }
            // An explicit user reload clears the guard for the active tab.
            ActivityScenario.launch(MainActivity::class.java).use { scenario ->
                scenario.onActivity { activity ->
                    val reload = MainActivity::class.java
                        .getDeclaredMethod("reloadActive")
                        .apply { isAccessible = true }
                    reload.invoke(activity)
                    assertFalse(
                        "explicit reload must clear the crash guard",
                        RenderCrashGuard(prefs).isGuarded("asset:welcome.md")
                    )
                }
            }
        } finally {
            prefs.edit().clear().commit()
        }
    }

    @Test
    fun closingASecondTabCommitsTheFirstAndIgnoresItsStaleUndo() {
        ActivityScenario.launch(MainActivity::class.java).use { scenario ->
            scenario.onActivity { activity ->
                val tabs = tabsOf(activity)
                tabs.clear()
                for (i in 1..3) {
                    tabs.add(
                        DocTab(
                            id = 9500L + i,
                            uri = Uri.parse("content://qmdv/doc/tab$i.md"),
                            assetName = null,
                            name = "tab$i.md",
                            html = "<p>tab$i</p>",
                            toc = emptyList(),
                            scrollY = 0,
                            searchQuery = "",
                            renderToken = 0,
                            renderedDark = false
                        )
                    )
                }
                val activeIndex = MainActivity::class.java
                    .getDeclaredField("activeIndex")
                    .apply { isAccessible = true }
                activeIndex.setInt(activity, 0)
                val refreshUi = MainActivity::class.java
                    .getDeclaredMethod("refreshUi")
                    .apply { isAccessible = true }
                refreshUi.invoke(activity)
            }
            // Open the tabs sheet so the Undo Snackbar has a host root.
            scenario.onActivity { activity ->
                activity.findViewById<View>(R.id.bottomTabsButton).performClick()
            }
            Shadows.shadowOf(Looper.getMainLooper()).idle()
            scenario.onActivity { activity ->
                val closeTab = MainActivity::class.java.getDeclaredMethod(
                    "closeTab",
                    Int::class.javaPrimitiveType,
                    Boolean::class.javaPrimitiveType
                ).apply { isAccessible = true }
                val pendingField = MainActivity::class.java
                    .getDeclaredField("pendingClose")
                    .apply { isAccessible = true }
                val snackbarField = MainActivity::class.java
                    .getDeclaredField("activeCloseSnackbar")
                    .apply { isAccessible = true }
                val tabs = tabsOf(activity)

                closeTab.invoke(activity, 0, true)
                val firstPending = pendingField.get(activity)
                assertNotNull("first close must keep an undo target", firstPending)
                val firstSnackbar = snackbarField.get(activity) as? Snackbar
                assertNotNull("first undo snackbar must be tracked", firstSnackbar)

                closeTab.invoke(activity, 0, true)
                val secondPending = pendingField.get(activity)
                assertNotNull("second close must become the undo target", secondPending)
                assertTrue(
                    "second close must replace the first pending close",
                    firstPending !== secondPending
                )
                val secondSnackbar = snackbarField.get(activity) as? Snackbar
                assertNotNull("second undo snackbar must be tracked", secondSnackbar)
                assertTrue(
                    "second undo snackbar must replace the first",
                    firstSnackbar !== secondSnackbar
                )
                assertEquals(1, tabs.size)
                assertEquals(9503L, tabs[0].id)

                // Stale Undo from the first Snackbar must not restore the first
                // tab or disturb the newer pending close.
                val staleUndo = firstSnackbar!!.view.findViewById<View>(
                    com.google.android.material.R.id.snackbar_action
                )
                assertNotNull("stale undo action missing", staleUndo)
                staleUndo.performClick()
                Shadows.shadowOf(Looper.getMainLooper()).idle()
                assertEquals("stale Undo must not restore the first tab", 1, tabs.size)
                assertEquals(9503L, tabs[0].id)
                assertSame(
                    "stale Undo must not clear the newer pending close",
                    secondPending,
                    pendingField.get(activity)
                )

                // The current Snackbar's Undo restores only the latest tab.
                val currentUndo = secondSnackbar!!.view.findViewById<View>(
                    com.google.android.material.R.id.snackbar_action
                )
                assertNotNull("current undo action missing", currentUndo)
                currentUndo.performClick()
                Shadows.shadowOf(Looper.getMainLooper()).idle()
                assertEquals(2, tabs.size)
                assertEquals(9502L, tabs[0].id)
                assertEquals(9503L, tabs[1].id)
                assertNull("current Undo must clear pendingClose", pendingField.get(activity))
            }
        }
    }

    @Test
    fun pendingCloseTabTokensStayPinnedDuringUndoWindow() {
        ActivityScenario.launch(MainActivity::class.java).use { scenario ->
            scenario.onActivity { activity ->
                val tabs = tabsOf(activity)
                val storeField = MainActivity::class.java.getDeclaredField("localMediaStore")
                storeField.isAccessible = true
                val store = storeField.get(activity) as LocalMediaStore
                val sync = MainActivity::class.java
                    .getDeclaredMethod("syncPinnedLocalMedia")
                    .apply { isAccessible = true }
                val pendingField = MainActivity::class.java
                    .getDeclaredField("pendingClose")
                    .apply { isAccessible = true }
                val pendingClass = Class.forName("dev.qmdv.app.MainActivity\$PendingClose")
                val pendingCtor = pendingClass
                    .getDeclaredConstructor(
                        DocTab::class.java,
                        Int::class.javaPrimitiveType,
                        Boolean::class.javaPrimitiveType
                    )
                    .apply { isAccessible = true }

                val token = store.register(
                    Uri.parse("content://qmdv/doc/undo.png"),
                    "image/png"
                )
                val closedTab = DocTab(
                    id = 9301L,
                    uri = Uri.parse("content://qmdv/doc/undo.md"),
                    assetName = null,
                    name = "undo.md",
                    html = "<img src=\"https://appassets.androidplatform.net/local-media/$token\">",
                    toc = emptyList(),
                    scrollY = 0,
                    searchQuery = "",
                    renderToken = 0,
                    renderedDark = false,
                    localMediaTokens = setOf(token)
                )
                pendingField.set(activity, pendingCtor.newInstance(closedTab, tabs.size, false))
                sync.invoke(activity)
                for (i in 0 until 300) {
                    store.register(Uri.parse("content://qmdv/doc/churn$i.png"), "image/png")
                }
                assertNotNull(
                    "pendingClose tab token must stay pinned during the undo window",
                    store.get(token)
                )

                // Undo restores the tab and keeps its tokens pinned.
                val restore = MainActivity::class.java
                    .getDeclaredMethod("restoreClosedTab")
                    .apply { isAccessible = true }
                restore.invoke(activity)
                assertNull("pendingClose must clear on undo", pendingField.get(activity))
                assertTrue(tabs.any { it.id == closedTab.id })
                assertNotNull(store.get(token))

                // Once the undo window commits, the closed tab's tokens unpin.
                val committedToken = store.register(
                    Uri.parse("content://qmdv/doc/committed.png"),
                    "image/png"
                )
                val committedTab = DocTab(
                    id = 9302L,
                    uri = Uri.parse("content://qmdv/doc/committed.md"),
                    assetName = null,
                    name = "committed.md",
                    html = "<img src=\"https://appassets.androidplatform.net/local-media/$committedToken\">",
                    toc = emptyList(),
                    scrollY = 0,
                    searchQuery = "",
                    renderToken = 0,
                    renderedDark = false,
                    localMediaTokens = setOf(committedToken)
                )
                pendingField.set(activity, pendingCtor.newInstance(committedTab, tabs.size, false))
                sync.invoke(activity)
                val commit = MainActivity::class.java
                    .getDeclaredMethod("commitPendingClose")
                    .apply { isAccessible = true }
                commit.invoke(activity)
                assertNull("pendingClose must clear on commit", pendingField.get(activity))
                for (i in 0 until 300) {
                    store.register(Uri.parse("content://qmdv/doc/churn2-$i.png"), "image/png")
                }
                assertNull(
                    "committed pendingClose token must no longer be pinned",
                    store.get(committedToken)
                )
                assertNotNull("open tab token must remain pinned", store.get(token))
            }
        }
    }

    @Test
    fun undoingAnInactiveTabCloseKeepsTheVisibleTabAndItsScroll() {
        ActivityScenario.launch(MainActivity::class.java).use { scenario ->
            scenario.onActivity { activity ->
                val tabs = tabsOf(activity)
                tabs.clear()
                fun docTab(id: Long, name: String, scrollY: Int = 0) = DocTab(
                    id = id,
                    uri = Uri.parse("content://qmdv/doc/$name"),
                    assetName = null,
                    name = name,
                    html = "<p>$name</p>",
                    toc = emptyList(),
                    scrollY = scrollY,
                    searchQuery = "",
                    renderToken = 0,
                    renderedDark = false,
                    accessSeq = id
                )
                val tabA = docTab(8101L, "a.md")
                val tabB = docTab(8102L, "b.md")
                val tabC = docTab(8103L, "c.md", scrollY = 321)
                tabs.addAll(listOf(tabA, tabB, tabC))
                val activeIndex = MainActivity::class.java
                    .getDeclaredField("activeIndex")
                    .apply { isAccessible = true }
                activeIndex.setInt(activity, 2)
                val displayedTabId = MainActivity::class.java
                    .getDeclaredField("displayedTabId")
                    .apply { isAccessible = true }
                val displayedHtml = MainActivity::class.java
                    .getDeclaredField("displayedHtml")
                    .apply { isAccessible = true }
                val displayedTheme = MainActivity::class.java
                    .getDeclaredField("displayedTheme")
                    .apply { isAccessible = true }
                val jsTheme = MainActivity::class.java
                    .getDeclaredMethod("jsThemeName")
                    .apply { isAccessible = true }
                displayedTabId.setLong(activity, tabC.id)
                displayedHtml.set(activity, tabC.html)
                displayedTheme.set(activity, jsTheme.invoke(activity))
                val refreshUi = MainActivity::class.java
                    .getDeclaredMethod("refreshUi")
                    .apply { isAccessible = true }
                refreshUi.invoke(activity)
            }
            // Open the tabs sheet so the Undo Snackbar has a host root.
            scenario.onActivity { activity ->
                activity.findViewById<View>(R.id.bottomTabsButton).performClick()
            }
            Shadows.shadowOf(Looper.getMainLooper()).idle()
            scenario.onActivity { activity ->
                val tabs = tabsOf(activity)
                val activeIndex = MainActivity::class.java
                    .getDeclaredField("activeIndex")
                    .apply { isAccessible = true }
                val displayedTabId = MainActivity::class.java
                    .getDeclaredField("displayedTabId")
                    .apply { isAccessible = true }
                val displayedHtml = MainActivity::class.java
                    .getDeclaredField("displayedHtml")
                    .apply { isAccessible = true }
                val pageLoadSequence = MainActivity::class.java
                    .getDeclaredField("pageLoadSequence")
                    .apply { isAccessible = true }
                val pendingField = MainActivity::class.java
                    .getDeclaredField("pendingClose")
                    .apply { isAccessible = true }
                val closeTab = MainActivity::class.java.getDeclaredMethod(
                    "closeTab",
                    Int::class.javaPrimitiveType,
                    Boolean::class.javaPrimitiveType
                ).apply { isAccessible = true }
                val restore = MainActivity::class.java
                    .getDeclaredMethod("restoreClosedTab")
                    .apply { isAccessible = true }
                val loadsBefore = pageLoadSequence.getLong(activity)

                // Close the first (inactive) tab while c.md stays visible.
                closeTab.invoke(activity, 0, true)
                assertEquals(listOf(8102L, 8103L), tabs.map { it.id })
                assertEquals(1, activeIndex.getInt(activity))
                assertNotNull("undo target must stay pending", pendingField.get(activity))

                restore.invoke(activity)
                assertEquals(listOf(8101L, 8102L, 8103L), tabs.map { it.id })
                assertEquals(
                    "restoring an inactive tab must not switch away from c.md",
                    2,
                    activeIndex.getInt(activity)
                )
                assertEquals(8103L, tabs[activeIndex.getInt(activity)].id)
                assertEquals(
                    "the visible tab's scroll position must be preserved",
                    321,
                    tabs[2].scrollY
                )
                assertEquals(
                    "restoring an inactive tab must not reload the visible page",
                    loadsBefore,
                    pageLoadSequence.getLong(activity)
                )
                assertEquals(
                    "the displayed tab must stay c.md",
                    tabs[2].id,
                    displayedTabId.getLong(activity)
                )
                assertSame(tabs[2].html, displayedHtml.get(activity))
                assertNull("undo must clear pendingClose", pendingField.get(activity))
            }
        }
    }

    @Test
    fun guardedTabHtmlIsNotEvictedAndShowsCrashPageWithoutRendering() {
        val context = ApplicationProvider.getApplicationContext<Context>()
        val prefs = context.getSharedPreferences("qmdv_crash_guard", Context.MODE_PRIVATE)
        prefs.edit().clear().commit()
        try {
            ActivityScenario.launch(MainActivity::class.java).use { scenario ->
                scenario.onActivity { activity ->
                    val guard = RenderCrashGuard(prefs)
                    val tabs = tabsOf(activity)
                    tabs.clear()
                    fun tab(id: Long, name: String, html: String?) = DocTab(
                        id = id,
                        uri = Uri.parse("content://qmdv/doc/$name"),
                        assetName = null,
                        name = name,
                        html = html,
                        toc = emptyList(),
                        scrollY = 0,
                        searchQuery = "",
                        renderToken = 0,
                        renderedDark = false,
                        accessSeq = id
                    )
                    val active = tab(8201L, "active.md", "<p>active</p>")
                    val guarded = tab(8202L, "guarded.md", "<p>old</p>")
                    val third = tab(8203L, "third.md", "<p>third</p>")
                    val fourth = tab(8204L, "fourth.md", "<p>fourth</p>")
                    tabs.addAll(listOf(active, guarded, third, fourth))
                    guard.mark(crashGuardKey(guarded))
                    val activeIndex = MainActivity::class.java
                        .getDeclaredField("activeIndex")
                        .apply { isAccessible = true }
                    activeIndex.setInt(activity, 0)

                    val trim = MainActivity::class.java
                        .getDeclaredMethod("trimTabHtmlCache")
                        .apply { isAccessible = true }
                    trim.invoke(activity)
                    assertEquals(
                        "guarded tab HTML must survive cache trimming",
                        "<p>old</p>",
                        guarded.html
                    )
                    assertNull("oldest non-guarded tab must still be evicted", third.html)
                    assertEquals("<p>fourth</p>", fourth.html)

                    // Even when the cached HTML is gone, selecting the guarded
                    // tab must show the error page without starting a render.
                    guarded.html = null
                    val selectTab = MainActivity::class.java
                        .getDeclaredMethod("selectTab", Int::class.javaPrimitiveType)
                        .apply { isAccessible = true }
                    selectTab.invoke(activity, 1)
                    assertNotNull("guarded tab must get the static error page", guarded.html)
                    assertTrue(
                        "guarded tab must not re-render the crashing document",
                        guarded.html!!.contains("前回の表示で問題が発生したため")
                    )
                    assertEquals(
                        "guarded tab must not start a background render",
                        0,
                        guarded.renderToken
                    )
                }
            }
        } finally {
            prefs.edit().clear().commit()
        }
    }

    @Test
    fun undoTabCloseKeepsCrashGuardUntilCommitOrNonUndoClose() {
        val context = ApplicationProvider.getApplicationContext<Context>()
        val prefs = context.getSharedPreferences("qmdv_crash_guard", Context.MODE_PRIVATE)
        prefs.edit().clear().commit()
        try {
            ActivityScenario.launch(MainActivity::class.java).use { scenario ->
                scenario.onActivity { activity ->
                    val guard = RenderCrashGuard(prefs)
                    val tabs = tabsOf(activity)
                    tabs.clear()
                    fun tab(id: Long, name: String) = DocTab(
                        id = id,
                        uri = Uri.parse("content://qmdv/doc/$name"),
                        assetName = null,
                        name = name,
                        html = "<p>$name</p>",
                        toc = emptyList(),
                        scrollY = 0,
                        searchQuery = "",
                        renderToken = 0,
                        renderedDark = false,
                        accessSeq = id
                    )
                    val first = tab(8301L, "first.md")
                    val second = tab(8302L, "second.md")
                    val third = tab(8300L, "third.md")
                    tabs.addAll(listOf(first, second, third))
                    val activeIndex = MainActivity::class.java
                        .getDeclaredField("activeIndex")
                        .apply { isAccessible = true }
                    activeIndex.setInt(activity, 0)
                    guard.mark(crashGuardKey(first))
                    val refreshUi = MainActivity::class.java
                        .getDeclaredMethod("refreshUi")
                        .apply { isAccessible = true }
                    refreshUi.invoke(activity)
                }
                scenario.onActivity { activity ->
                    activity.findViewById<View>(R.id.bottomTabsButton).performClick()
                }
                Shadows.shadowOf(Looper.getMainLooper()).idle()
                scenario.onActivity { activity ->
                    val guard = RenderCrashGuard(prefs)
                    val tabs = tabsOf(activity)
                    val closeTab = MainActivity::class.java.getDeclaredMethod(
                        "closeTab",
                        Int::class.javaPrimitiveType,
                        Boolean::class.javaPrimitiveType
                    ).apply { isAccessible = true }
                    val restore = MainActivity::class.java
                        .getDeclaredMethod("restoreClosedTab")
                        .apply { isAccessible = true }
                    val commit = MainActivity::class.java
                        .getDeclaredMethod("commitPendingClose")
                        .apply { isAccessible = true }
                    val pendingField = MainActivity::class.java
                        .getDeclaredField("pendingClose")
                        .apply { isAccessible = true }

                    // Closing with Undo pending must keep the guard.
                    closeTab.invoke(activity, 0, true)
                    assertNotNull("undo target must stay pending", pendingField.get(activity))
                    assertTrue(
                        "guard must survive while Undo is pending",
                        guard.isGuarded("content://qmdv/doc/first.md")
                    )

                    // Undo restores the tab and preserves the guard.
                    restore.invoke(activity)
                    assertTrue(tabs.any { it.id == 8301L })
                    assertTrue(
                        "guard must survive an Undo restore",
                        guard.isGuarded("content://qmdv/doc/first.md")
                    )

                    // Committing the removal drops the guard.
                    closeTab.invoke(activity, tabs.indexOfFirst { it.id == 8301L }, true)
                    assertTrue(guard.isGuarded("content://qmdv/doc/first.md"))
                    commit.invoke(activity)
                    assertFalse(
                        "commitPendingClose must clear the removed tab's guard",
                        guard.isGuarded("content://qmdv/doc/first.md")
                    )

                    // A close without Undo clears the guard immediately.
                    guard.mark("content://qmdv/doc/second.md")
                    closeTab.invoke(activity, tabs.indexOfFirst { it.id == 8302L }, false)
                    assertFalse(
                        "non-undo close must clear the guard immediately",
                        guard.isGuarded("content://qmdv/doc/second.md")
                    )
                }
            }
        } finally {
            prefs.edit().clear().commit()
        }
    }

    @Test
    fun remoteImagesSwitchIsPersistedAndDefaultsToOn() {
        val context = ApplicationProvider.getApplicationContext<Context>()
        val prefs = context.getSharedPreferences("qmdv_settings", Context.MODE_PRIVATE)
        prefs.edit().remove("load_remote_images").apply()
        try {
            ActivityScenario.launch(MainActivity::class.java).use { scenario ->
                scenario.onActivity { activity ->
                    activity.findViewById<View>(R.id.bottomDisplayButton).performClick()
                }
                Shadows.shadowOf(Looper.getMainLooper()).idle()
                val dialog = ShadowDialog.getLatestDialog() as BottomSheetDialog
                val switch = dialog.findViewById<SwitchMaterial>(R.id.displayLoadRemoteImages)
                assertNotNull("display sheet has no remote-images switch", switch)
                assertTrue("remote images should default to shown", switch!!.isChecked)
                assertEquals("リモート画像を表示", switch.text.toString())

                scenario.onActivity { switch.performClick() }
                Shadows.shadowOf(Looper.getMainLooper()).idle()
                scenario.onActivity { activity ->
                    val saved = activity.getSharedPreferences("qmdv_settings", Context.MODE_PRIVATE)
                    assertFalse(
                        "turning remote images off must be persisted",
                        saved.getBoolean("load_remote_images", true)
                    )
                    val field = MainActivity::class.java.getDeclaredField("loadRemoteImages")
                    field.isAccessible = true
                    assertEquals(false, field.get(activity))
                }

                scenario.onActivity { switch.performClick() }
                Shadows.shadowOf(Looper.getMainLooper()).idle()
                scenario.onActivity { activity ->
                    val saved = activity.getSharedPreferences("qmdv_settings", Context.MODE_PRIVATE)
                    assertTrue(
                        "turning remote images on must be persisted",
                        saved.getBoolean("load_remote_images", false)
                    )
                    val field = MainActivity::class.java.getDeclaredField("loadRemoteImages")
                    field.isAccessible = true
                    assertEquals(true, field.get(activity))
                }
                scenario.onActivity { dialog.dismiss() }
            }
        } finally {
            prefs.edit().putBoolean("load_remote_images", true).apply()
        }
    }

    @Test
    fun resolveMarkdownImagesInjectsRemoteProxyOnlyWhenEnabled() {
        ActivityScenario.launch(MainActivity::class.java).use { scenario ->
            scenario.onActivity { activity ->
                val tab = tabsOf(activity)[0]
                val html = "<span class=\"qmdv-image\" role=\"img\" alt=\"pic\" " +
                    "data-remote-src=\"https://example.com/a.png\">" +
                    "<img class=\"qmdv-md-img\" data-remote-src=\"https://example.com/a.png\" alt=\"pic\">" +
                    "<span class=\"qmdv-image-fallback\">pic</span></span>"
                val method = MainActivity::class.java.getDeclaredMethod(
                    "resolveMarkdownImagesInHtml",
                    DocTab::class.java,
                    String::class.java,
                    DocumentFile::class.java,
                    Boolean::class.javaPrimitiveType,
                    Boolean::class.javaPrimitiveType,
                    kotlin.jvm.functions.Function1::class.java,
                    kotlin.jvm.functions.Function1::class.java
                )
                method.isAccessible = true
                val localTokens = ArrayList<String>()
                val remoteTokens = ArrayList<String>()
                val onLocal: (String) -> Unit = { localTokens.add(it) }
                val onRemote: (String) -> Unit = { remoteTokens.add(it) }

                val enabled = method.invoke(
                    activity,
                    tab,
                    html,
                    null,
                    true,
                    true,
                    onLocal,
                    onRemote
                ) as String
                assertTrue(enabled, enabled.contains("qmdv-image is-loaded"))
                assertTrue(
                    enabled,
                    enabled.contains("src=\"https://appassets.androidplatform.net/remote-media/r")
                )
                assertTrue(enabled, enabled.contains("loading=\"lazy\""))
                assertTrue(enabled, enabled.contains("decoding=\"async\""))
                assertTrue(enabled, enabled.contains("onerror="))
                assertFalse(enabled, enabled.contains(" src=\"https://example.com"))
                assertEquals(1, remoteTokens.size)
                assertEquals(0, localTokens.size)
                val storeField = MainActivity::class.java.getDeclaredField("remoteMediaStore")
                storeField.isAccessible = true
                val store = storeField.get(activity) as RemoteMediaStore
                assertNotNull(store.get(remoteTokens[0]))

                val disabled = method.invoke(
                    activity,
                    tab,
                    html,
                    null,
                    true,
                    false,
                    onLocal,
                    onRemote
                ) as String
                assertEquals("disabled setting must leave placeholders untouched", html, disabled)
                assertEquals(1, remoteTokens.size)
            }
        }
    }

    @Test
    fun clearCachesClearsRemoteMediaStoreAndRemoteImageCache() {
        ActivityScenario.launch(MainActivity::class.java).use { scenario ->
            scenario.onActivity { activity ->
                val storeField = MainActivity::class.java.getDeclaredField("remoteMediaStore")
                storeField.isAccessible = true
                val store = storeField.get(activity) as RemoteMediaStore
                val token = store.register("https://example.com/a.png")
                assertNotNull(token)

                val loaderField = MainActivity::class.java.getDeclaredField("remoteImageLoader")
                loaderField.isAccessible = true
                val loader = loaderField.get(activity) as RemoteImageLoader
                val cacheField = RemoteImageLoader::class.java.getDeclaredField("cache")
                cacheField.isAccessible = true
                val cache = cacheField.get(loader) as RemoteImageCache
                cache.put("https://example.com/a.png", RemoteImage(ByteArray(4), "image/png"))
                assertEquals(1, cache.size())

                val clearCaches = MainActivity::class.java.getDeclaredMethod("clearCaches")
                clearCaches.isAccessible = true
                clearCaches.invoke(activity)

                assertNull("remote tokens must be dropped", store.get(token!!))
                assertEquals(0, store.size())
                assertEquals(0, cache.size())
                assertEquals(0L, cache.bytes())
            }
        }
    }

    @Test
    fun displaySheetPersistsTabWidthPreset() {
        val prefs = ApplicationProvider.getApplicationContext<Context>()
            .getSharedPreferences("qmdv_settings", Context.MODE_PRIVATE)
        prefs.edit().remove("tab_width").commit()

        ActivityScenario.launch(MainActivity::class.java).use { scenario ->
            scenario.onActivity { activity ->
                activity.findViewById<View>(R.id.bottomDisplayButton).performClick()
            }
            Shadows.shadowOf(Looper.getMainLooper()).idle()
            val dialog = ShadowDialog.getLatestDialog() as BottomSheetDialog
            scenario.onActivity {
                val group = dialog.findViewById<MaterialButtonToggleGroup>(R.id.displayTabWidthGroup)
                assertNotNull("tab width toggle group missing", group)
                assertEquals(R.id.displayTabWidth4, group!!.checkedButtonId)
                group.check(R.id.displayTabWidth2)
                assertEquals(2, prefs.getInt("tab_width", 4))
                group.check(R.id.displayTabWidth8)
                assertEquals(8, prefs.getInt("tab_width", 4))
                dialog.dismiss()
            }
        }
    }

    @Test
    fun searchOptionTogglesUpdateStateAndParseResultJson() {
        ActivityScenario.launch(MainActivity::class.java).use { scenario ->
            scenario.onActivity { activity ->
                activity.findViewById<View>(R.id.bottomSearchButton).performClick()
                val caseBtn = activity.findViewById<com.google.android.material.button.MaterialButton>(
                    R.id.searchCaseSensitive
                )
                val wordBtn = activity.findViewById<com.google.android.material.button.MaterialButton>(
                    R.id.searchWholeWord
                )
                val regexBtn = activity.findViewById<com.google.android.material.button.MaterialButton>(
                    R.id.searchRegex
                )
                assertNotNull(caseBtn)
                assertNotNull(wordBtn)
                assertNotNull(regexBtn)

                caseBtn.performClick()
                wordBtn.performClick()
                regexBtn.performClick()

                val caseField = MainActivity::class.java.getDeclaredField("searchCaseSensitive")
                val wordField = MainActivity::class.java.getDeclaredField("searchWholeWord")
                val regexField = MainActivity::class.java.getDeclaredField("searchRegex")
                caseField.isAccessible = true
                wordField.isAccessible = true
                regexField.isAccessible = true
                assertTrue(caseField.getBoolean(activity))
                assertTrue(wordField.getBoolean(activity))
                assertTrue(regexField.getBoolean(activity))
            }
        }

        assertNull(MainActivity.parseSearchResultJson("null"))
        assertNull(MainActivity.parseSearchResultJson(""))
        val ok = MainActivity.parseSearchResultJson("""{"count":5,"active":1,"error":null}""")
        assertNotNull(ok)
        assertEquals(5, ok!!.count)
        assertEquals(1, ok.active)
        assertNull(ok.error)
        assertEquals("2/5", MainActivity.formatSearchResultCount(ok.count, ok.active))
        assertEquals("0件", MainActivity.formatSearchResultCount(0, -1))

        val err = MainActivity.parseSearchResultJson("""{"count":0,"active":-1,"error":"Invalid regex"}""")
        assertNotNull(err)
        assertEquals("Invalid regex", err!!.error)
    }

    @Test
    fun externalSchemePolicyAllowsFileAndCustomSchemesAndBlocksDangerousOnes() {
        for (allowed in listOf(
            "https://example.com/a",
            "http://example.com",
            "mailto:dev@qmdv.local",
            "file:///sdcard/notes/a.md",
            "vscode://file/C:/docs/a.md:10:5",
            "obsidian://open?vault=notes&file=a",
            "tel:+81-3-1234-5678",
            "ftp://example.com/file"
        )) {
            assertTrue("should allow $allowed", MainActivity.isAllowedExternalScheme(allowed))
        }
        for (blocked in listOf(
            "javascript:alert(1)",
            "JavaScript:alert(1)",
            "vbscript:msgbox(1)",
            "data:text/html,<script>x</script>",
            "blob:https://example.com/uuid",
            "about:blank",
            "srcdoc:<script>x</script>",
            "intent://scan/#Intent;end",
            "content://provider/item",
            "//evil/share",
            "\\\\server\\share",
            "https://example.com/\nfoo",
            ""
        )) {
            assertFalse("should block $blocked", MainActivity.isAllowedExternalScheme(blocked))
        }
    }

    @Test
    fun handleNavigationSafelyCatchesMissingHandlerForCustomSchemes() {
        ActivityScenario.launch(MainActivity::class.java).use { scenario ->
            scenario.onActivity { activity ->
                val handleNav = MainActivity::class.java
                    .getDeclaredMethod("handleNavigation", Uri::class.java)
                handleNav.isAccessible = true
                // Blocked scheme returns true without throwing.
                assertEquals(true, handleNav.invoke(activity, Uri.parse("javascript:alert(1)")))
                // Custom & file schemes return true and catch ActivityNotFoundException safely.
                assertEquals(true, handleNav.invoke(activity, Uri.parse("vscode://file/a.md:1:1")))
                assertEquals(true, handleNav.invoke(activity, Uri.parse("file:///sdcard/a.md")))
            }
        }
    }

    @Test
    fun extractSourceSliceHandlesUtf8BoundariesAndRejectsInvalidRanges() {
        val raw = "## タイトル\n\nHello **世界**\n".toByteArray(Charsets.UTF_8)
        assertEquals("## タイトル", MainActivity.extractSourceSliceFromBytes(raw, 0, 15))
        assertEquals("**世界**", MainActivity.extractSourceSliceFromBytes(raw, 23, 33))
        // Mid-character byte offset snaps outward cleanly instead of producing U+FFFD.
        val snapped = MainActivity.extractSourceSliceFromBytes(raw, 4, 7)
        assertEquals("タイ", snapped)
        assertNull(MainActivity.extractSourceSliceFromBytes(null, 0, 5))
        assertNull(MainActivity.extractSourceSliceFromBytes(raw, -1, 5))
        assertNull(MainActivity.extractSourceSliceFromBytes(raw, 5, 5))
        assertNull(MainActivity.extractSourceSliceFromBytes(raw, 0, raw.size + 1))

        val withBom = byteArrayOf(0xEF.toByte(), 0xBB.toByte(), 0xBF.toByte()) + "abc".toByteArray()
        assertEquals("abc", MainActivity.decodeUtf8StripBom(withBom))
        assertEquals("abc", MainActivity.decodeUtf8StripBom("abc".toByteArray()))
    }

    @Test
    fun localMediaHandlerRejectsSvgExceedingRemoteSvgByteLimit() {
        val context = ApplicationProvider.getApplicationContext<Context>()
        val svgUri = Uri.parse("content://qmdv.image.test/document/oversized.svg")
        val oversized = ByteArray(MAX_REMOTE_SVG_BYTES.toInt() + 1) { ' '.code.toByte() }
        "<svg>".toByteArray(Charsets.UTF_8).copyInto(oversized, 0)
        "</svg>".toByteArray(Charsets.UTF_8).copyInto(oversized, oversized.size - 6)
        Shadows.shadowOf(context.contentResolver)
            .registerInputStreamSupplier(svgUri) { ByteArrayInputStream(oversized) }

        ActivityScenario.launch(MainActivity::class.java).use { scenario ->
            scenario.onActivity { activity ->
                val storeField = MainActivity::class.java.getDeclaredField("localMediaStore")
                storeField.isAccessible = true
                val store = storeField.get(activity) as LocalMediaStore
                val getter = MainActivity::class.java.getDeclaredMethod("getAssetLoader")
                getter.isAccessible = true
                val loader = getter.invoke(activity) as androidx.webkit.WebViewAssetLoader

                val token = store.register(svgUri, "image/svg+xml")
                val response = loader.shouldInterceptRequest(
                    Uri.parse("https://appassets.androidplatform.net/local-media/$token")
                )
                assertNotNull("oversized local SVG must return an error response", response)
                assertEquals(415, response!!.statusCode)
            }
        }
    }

    @Test
    fun toggleTaskFailureAfterTabSwitchDropsStaleHtmlWithoutRevertingNewTab() {
        ActivityScenario.launch(MainActivity::class.java).use { scenario ->
            scenario.onActivity { activity ->
                val tabs = tabsOf(activity)
                val firstTab = DocTab(
                    id = 9001L,
                    uri = Uri.parse("content://qmdv.task.test/missing.md"),
                    assetName = null,
                    name = "first.md",
                    html = "<p>cached</p>",
                    toc = emptyList(),
                    scrollY = 0,
                    searchQuery = "",
                    renderToken = 1,
                    renderedDark = false,
                    isMarkdownDoc = true
                )
                val secondTab = DocTab(
                    id = 9002L,
                    uri = Uri.parse("content://qmdv.task.test/second.md"),
                    assetName = null,
                    name = "second.md",
                    html = "<p>other</p>",
                    toc = emptyList(),
                    scrollY = 0,
                    searchQuery = "",
                    renderToken = 2,
                    renderedDark = false,
                    isMarkdownDoc = true
                )
                tabs.clear()
                tabs.add(firstTab)
                tabs.add(secondTab)

                val activeIndexField = MainActivity::class.java.getDeclaredField("activeIndex")
                activeIndexField.isAccessible = true
                activeIndexField.setInt(activity, 0)

                val webView = activity.findViewById<WebView>(R.id.webView)
                val shadowWebView = Shadows.shadowOf(webView)
                webView.evaluateJavascript("/*before-toggle*/", null)
                Shadows.shadowOf(Looper.getMainLooper()).idle()

                val bridgeClass = MainActivity::class.java.declaredClasses
                    .first { it.simpleName == "QmdvAndroidBridge" }
                val bridgeCtor = bridgeClass.getDeclaredConstructor(MainActivity::class.java)
                bridgeCtor.isAccessible = true
                val bridge = bridgeCtor.newInstance(activity)
                val toggleTask = bridgeClass.getDeclaredMethod(
                    "toggleTask",
                    Int::class.javaPrimitiveType,
                    Boolean::class.javaPrimitiveType
                )
                toggleTask.isAccessible = true
                toggleTask.invoke(bridge, 3, true)

                // Switch active tab before the IO failure callback drains on the UI thread.
                activeIndexField.setInt(activity, 1)

                val ioExecField = MainActivity::class.java.getDeclaredField("ioExecutor")
                ioExecField.isAccessible = true
                val ioExec = ioExecField.get(activity) as java.util.concurrent.ExecutorService
                ioExec.submit {}.get()
                Shadows.shadowOf(Looper.getMainLooper()).idle()

                assertNull("original tab html must be invalidated on failure", firstTab.html)
                assertEquals("other tab html must stay intact", "<p>other</p>", secondTab.html)
                assertNull(
                    "must not revert task checkbox on switched active tab",
                    shadowWebView.lastEvaluatedJavascript?.takeIf { it.contains("qmdvRevertTask") }
                )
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
