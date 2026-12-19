package dev.qmdv.app

import android.content.Context
import android.content.Intent
import android.content.SharedPreferences
import android.content.res.ColorStateList
import android.content.res.Configuration
import android.graphics.Color
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.provider.DocumentsContract
import android.text.Editable
import android.text.TextWatcher
import android.view.HapticFeedbackConstants
import android.view.KeyEvent
import android.view.LayoutInflater
import android.view.Menu
import android.view.MenuItem
import android.view.View
import android.view.ViewGroup
import android.view.WindowManager
import android.widget.FrameLayout
import android.widget.PopupMenu
import android.widget.ProgressBar
import android.view.animation.DecelerateInterpolator
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.InputMethodManager
import android.webkit.RenderProcessGoneDetail
import android.webkit.WebResourceRequest
import android.webkit.WebResourceResponse
import android.webkit.WebSettings
import android.webkit.WebStorage
import android.webkit.WebView
import android.widget.EditText
import android.widget.ImageButton
import android.widget.LinearLayout
import android.widget.RadioGroup
import android.widget.TextView
import android.widget.Toast
import androidx.activity.OnBackPressedCallback
import androidx.activity.result.contract.ActivityResultContracts
import androidx.appcompat.app.AppCompatActivity
import androidx.appcompat.app.AppCompatDelegate
import androidx.appcompat.view.ContextThemeWrapper
import androidx.core.content.ContextCompat
import androidx.core.graphics.drawable.DrawableCompat
import androidx.core.view.ViewCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.widget.ImageViewCompat
import androidx.core.widget.TextViewCompat
import androidx.documentfile.provider.DocumentFile
import androidx.recyclerview.widget.LinearLayoutManager
import androidx.recyclerview.widget.RecyclerView
import androidx.webkit.WebViewAssetLoader
import androidx.webkit.WebViewClientCompat
import com.google.android.material.appbar.AppBarLayout
import com.google.android.material.appbar.MaterialToolbar
import com.google.android.material.bottomsheet.BottomSheetDialog
import com.google.android.material.button.MaterialButton
import com.google.android.material.button.MaterialButtonToggleGroup
import com.google.android.material.slider.Slider
import com.google.android.material.snackbar.Snackbar
import com.google.android.material.switchmaterial.SwitchMaterial
import org.json.JSONArray
import org.json.JSONObject
import org.json.JSONTokener
import java.io.ByteArrayInputStream
import java.io.File
import java.util.Collections
import java.util.LinkedHashMap
import java.util.Locale
import java.util.concurrent.ExecutorService
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit

/**
 * qmdv for Android: tabbed, read-only Markdown/code viewer backed by the Rust
 * renderer and an offline WebView (bundled Mermaid + KaTeX).
 *
 * The phone UI is a Material 3 edge-to-edge shell: a toolbar, the document
 * WebView, and a bottom operation bar that can be swapped for a search field.
 * Navigation, display settings, and the open-tab list live in bottom sheets.
 */
class MainActivity : AppCompatActivity() {

    private lateinit var rootLayout: View
    private lateinit var mainContent: ViewGroup
    private lateinit var appBarLayout: AppBarLayout
    private lateinit var toolbar: MaterialToolbar
    private lateinit var appBarDivider: View
    private lateinit var webViewContainer: FrameLayout
    private lateinit var webView: WebView
    private lateinit var loadingProgress: ProgressBar
    private lateinit var bottomChrome: View
    private lateinit var bottomBar: LinearLayout
    private lateinit var bottomNavButton: TextView
    private lateinit var bottomOpenButton: TextView
    private lateinit var bottomRecentButton: TextView
    private lateinit var bottomSearchButton: TextView
    private lateinit var bottomDisplayButton: TextView
    private lateinit var bottomTabsButton: TextView
    private lateinit var searchBar: LinearLayout
    private lateinit var searchInput: EditText
    private lateinit var searchCount: TextView
    private lateinit var searchDivider: View
    private lateinit var searchClear: ImageButton
    private lateinit var searchPrev: ImageButton
    private lateinit var searchNext: ImageButton
    private lateinit var searchClose: ImageButton
    private lateinit var searchCaseSensitiveButton: MaterialButton
    private lateinit var searchWholeWordButton: MaterialButton
    private lateinit var searchRegexButton: MaterialButton
    private lateinit var searchError: TextView

    private val tabs = mutableListOf<DocTab>()
    private var activeIndex = -1
    private var nextTabId = 1L
    private var darkTheme = false
    private var themeMode = ThemeMode.SYSTEM

    /** Lightweight persisted settings (theme, text zoom, toggles, recent). */
    private val preferences: SharedPreferences by lazy {
        getSharedPreferences(ViewerSettingsStore.PREFS_NAME, MODE_PRIVATE)
    }
    /** Remembers a renderer-crashing tab across the recovery `recreate()`. */
    private val crashGuard: RenderCrashGuard by lazy {
        RenderCrashGuard(getSharedPreferences("qmdv_crash_guard", MODE_PRIVATE))
    }
    private var textZoomPercent = ViewerSettingsStore.DEFAULT_TEXT_ZOOM
    private var tabWidth = NativeBridge.DEFAULT_TAB_WIDTH
    private var wordWrap = false
    /** "auto" | "readable" | "fixed"; Android defaults to responsive auto fit. */
    private var pageWidth = ViewerSettingsStore.PAGE_WIDTH_AUTO
    /** Render single Markdown newlines as real line breaks. */
    private var hardBreaks = false
    private var keepScreenOn = false
    /** Floating "current chapter" badge at the top of the reading area. */
    private var chapterBadge = true
    private var hideBarsOnScroll = true
    private var showHiddenFiles = true
    /** Fetch remote Markdown images through the bounded `/remote-media/` proxy. */
    @Volatile
    private var loadRemoteImages = true
    /**
     * UTF-8 bytes (without leading BOM) of the active Markdown tab for raw
     * Markdown source copying from the WebView JS bridge thread.
     */
    @Volatile
    private var activeSourceUtf8: ByteArray? = null
    private var searchCaseSensitive = false
    private var searchWholeWord = false
    private var searchRegex = false
    /** Opaque token -> allowed content URI map for local image requests. */
    private val localMediaStore = LocalMediaStore()
    /** Opaque token -> validated remote URL map for proxied remote images. */
    private val remoteMediaStore = RemoteMediaStore()
    /** SSRF-safe fetcher + bounded in-memory LRU cache for remote images. */
    private val remoteImageLoader = RemoteImageLoader()
    private var pendingScroll = 0
    private var pendingSearch = ""
    private var suppressSearchWatcher = false
    private var backCallback: OnBackPressedCallback? = null
    /** The Mermaid lightbox is a page-local overlay; back must close it first. */
    private var lightboxOpen = false

    private var chromeHidden = false
    private var barScrollAccum = 0
    /** System/cutout/IME insets the page must keep even when bars are hidden. */
    private var contentTopInset = 0
    private var contentBottomInset = 0
    /**
     * Programmatic jumps (restore scroll / outline / search) also change
     * `WebView.scrollY`; without this window the auto-hide chrome would react
     * to them as if the user had flicked the page.
     */
    private var chromeAutoHideSuppressedUntilMs = 0L

    /** True while the active tab only shows the "読み込み中…" placeholder. */
    private var showingPlaceholder = false
    /** What the WebView currently shows, to make `showTab` idempotent. */
    private var displayedTabId = -1L
    private var displayedHtml: String? = null
    private var displayedTheme: String? = null
    private var displayedPlaceholder = false
    /** Activity-wide LRU clock for [DocTab.accessSeq]. */
    private var accessSequence = 0L
    /** Monotonic id for the page currently requested from the WebView. */
    private var pageLoadSequence = 0L
    private var requestedPageToken = 0L
    /** Token whose finish has already been applied (anchors must not repeat it). */
    private var processedPageToken = 0L
    private var pageIsPlaceholder = false
    /** A dead renderer is not reused; the activity is recreated instead. */
    private var rendererGone = false
    /**
     * Bumped by [clearCaches]; a background render started before the bump
     * must never cache or display its now-stale local-media tokens.
     */
    private var cacheGeneration = 0

    private val renderExecutor = Executors.newSingleThreadExecutor()
    private val ioExecutor = Executors.newSingleThreadExecutor()
    /**
     * Session writes live on their own executor so an in-flight SAF tree scan
     * can never delay (or be cancelled together with) the `onPause` flush.
     */
    private val sessionExecutor = Executors.newSingleThreadExecutor()
    /** Guards the single-flight session writer (snapshot from the UI thread). */
    private val sessionWriteLock = Any()
    private var sessionWriteInFlight = false
    private var pendingSessionState: SessionState? = null
    private val mainHandler = Handler(Looper.getMainLooper())
    private var searchDebounce: Runnable? = null

    /** Delayed indeterminate loading bar shared by all render jobs. */
    private var loadingRunnable: Runnable? = null
    private var loadingToken = 0

    /** Current local query for the outline / tree filter field. */
    private var navFilterQuery = ""

    private var treeRoot: DocumentFile? = null
    /** The raw `OpenDocumentTree` URI; [treeRoot]'s URI is a document URI. */
    private var treeRootUri: Uri? = null
    /** Invalidates in-flight scans so a stale tree cannot overwrite the adapter. */
    private var treeGeneration = 0
    private val expandedTreeKeys = mutableSetOf<String>()

    /**
     * SAF directory listings keyed by directory URI. Listing one folder costs a
     * Binder round-trip plus one IPC per child; without this every expand /
     * collapse rebuilt the whole tree from the root. Bounded LRU so walking a
     * huge file system cannot grow the heap without limit.
     */
    private val dirCache = Collections.synchronizedMap(
        object : LinkedHashMap<String, List<CachedEntry>>(16, 0.75f, true) {
            override fun removeEldestEntry(
                eldest: MutableMap.MutableEntry<String, List<CachedEntry>>?
            ): Boolean = size > SafDocumentHelper.DIR_CACHE_MAX_ENTRIES
        }
    )

    /** In-memory mirror of the persisted "最近" list (see [SessionStore]). */
    private var recentEntries: List<SavedRecent> = emptyList()
    private var sessionSave: Runnable? = null

    private var navMode = DrawerMode.OUTLINE
    private var navSheet: BottomSheetDialog? = null
    private var displaySheet: BottomSheetDialog? = null
    private var navTreeAdapter: TreeAdapter? = null
    private var navOutlineAdapter: OutlineAdapter? = null
    private var navRecentAdapter: RecentAdapter? = null

    private var tabsSheet: BottomSheetDialog? = null
    private var tabsAdapter: TabsAdapter? = null
    private var pendingClose: PendingClose? = null
    private var activeCloseSnackbar: Snackbar? = null

    private data class PendingClose(val tab: DocTab, val index: Int, val wasActive: Boolean)

    private data class Palette(
        val surface: Int,
        val surfaceAlt: Int,
        val border: Int,
        val text: Int,
        val muted: Int,
        val accent: Int,
        val page: Int,
        val isDark: Boolean
    )

    private val assetLoader: WebViewAssetLoader by lazy {
        WebViewAssetLoader.Builder()
            .setDomain(ASSET_HOST)
            .addPathHandler("/assets/", WebViewAssetLoader.AssetsPathHandler(this))
            .addPathHandler("/local-media/", LocalMediaPathHandler())
            .addPathHandler(REMOTE_MEDIA_PATH_PREFIX, RemoteMediaPathHandler())
            .build()
    }

    private val openDocumentLauncher =
        registerForActivityResult(ActivityResultContracts.OpenDocument()) { uri ->
            if (uri != null) {
                SafDocumentHelper.persistRead(contentResolver, uri)
                openUri(uri)
            }
        }

    private val openTreeLauncher =
        registerForActivityResult(ActivityResultContracts.OpenDocumentTree()) { uri ->
            if (uri != null) {
                setTreeRoot(uri)
            }
        }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        SessionStore.deleteLegacySessionFile(filesDir)
        val settings = ViewerSettingsStore.load(preferences)
        themeMode = settings.themeMode
        // Align the resource configuration with the saved palette before the
        // first inflation; the in-app picker repaints in place afterwards.
        AppCompatDelegate.setDefaultNightMode(ViewerSettingsStore.nightModeFor(themeMode))
        WindowCompat.setDecorFitsSystemWindows(window, false)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
            // Punch-hole camera: draw into the cutout and apply the safe
            // displayCutout insets ourselves in `setupInsets`.
            window.attributes = window.attributes.apply {
                layoutInDisplayCutoutMode =
                    WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES
            }
        }
        setContentView(R.layout.activity_main)

        bindViews()
        // The WebView lives under the chrome in a FrameLayout: its top/bottom
        // margins mirror the visible bar heights so hiding the bars really
        // grows the reading area instead of leaving blank strips.
        appBarLayout.addOnLayoutChangeListener { _, _, _, _, _, _, _, _, _ ->
            scheduleContentMargins()
        }
        bottomChrome.addOnLayoutChangeListener { _, _, _, _, _, _, _, _, _ ->
            scheduleContentMargins()
        }
        darkTheme = isDarkFor(themeMode)
        textZoomPercent = settings.textZoomPercent
        tabWidth = settings.tabWidth
        wordWrap = settings.wordWrap
        pageWidth = settings.pageWidth
        hardBreaks = settings.hardBreaks
        keepScreenOn = settings.keepScreenOn
        chapterBadge = settings.chapterBadge
        hideBarsOnScroll = settings.hideBarsOnScroll
        showHiddenFiles = settings.showHiddenFiles
        loadRemoteImages = settings.loadRemoteImages

        setSupportActionBar(toolbar)
        setupInsets()
        setupWebView()
        setupSearch()
        setupBottomBar()
        setupBackNavigation()
        toolbar.setOnClickListener { showTabsSheet() }

        // セッションは毎回復元する。savedInstanceState だけではタブの URI 一覧
        // を持てないため、起動インテント (ACTION_VIEW) の処理だけを初回起動に限定する。
        val guardedKey = crashGuard.guardedKey()
        val restored = restoreSession()
        val restoredActive = tabs.getOrNull(activeIndex)
        val guardedTab = restoredActive?.takeIf {
            guardedKey != null && crashGuardKey(it) == guardedKey
        }
        if (guardedTab != null) {
            // Show a safe error page instead of auto-rendering the tab that
            // just killed the renderer (prevents an infinite recreate loop).
            guardedTab.html = guardedCrashPage()
            guardedTab.toc = emptyList()
            guardedTab.renderedDark = darkTheme
        }
        if (savedInstanceState == null) {
            handleIntent(intent)
        }
        if (tabs.isEmpty()) {
            ensureWelcomeTab(guardedKey)
        } else {
            val activeTab = tabs.getOrNull(activeIndex)
            if (guardedTab != null && activeTab === guardedTab) {
                showTab(activeTab)
            } else if (restored && activeTab != null && activeTab.html == null) {
                // No launch intent replaced the restored tab: display it now.
                // Tabs opened from an intent already have their placeholder page.
                showTab(activeTab)
            }
        }
        refreshUi()
        applyChromeTheme()
        applyKeepScreenOn()
        applyWordWrap()
        applyChapterBadge()
    }

    private fun bindViews() {
        rootLayout = findViewById(R.id.rootLayout)
        mainContent = findViewById(R.id.mainContent)
        appBarLayout = findViewById(R.id.appBarLayout)
        toolbar = findViewById(R.id.toolbar)
        appBarDivider = findViewById(R.id.appBarDivider)
        webViewContainer = findViewById(R.id.webViewContainer)
        webView = findViewById(R.id.webView)
        loadingProgress = findViewById(R.id.loadingProgress)
        bottomChrome = findViewById(R.id.bottomChrome)
        bottomBar = findViewById(R.id.bottomBar)
        bottomNavButton = findViewById(R.id.bottomNavButton)
        bottomOpenButton = findViewById(R.id.bottomOpenButton)
        bottomRecentButton = findViewById(R.id.bottomRecentButton)
        bottomSearchButton = findViewById(R.id.bottomSearchButton)
        bottomDisplayButton = findViewById(R.id.bottomDisplayButton)
        bottomTabsButton = findViewById(R.id.bottomTabsButton)
        searchBar = findViewById(R.id.searchBar)
        searchInput = findViewById(R.id.searchInput)
        searchCount = findViewById(R.id.searchCount)
        searchDivider = findViewById(R.id.searchDivider)
        searchClear = findViewById(R.id.searchClear)
        searchPrev = findViewById(R.id.searchPrev)
        searchNext = findViewById(R.id.searchNext)
        searchClose = findViewById(R.id.searchClose)
        searchCaseSensitiveButton = findViewById(R.id.searchCaseSensitive)
        searchWholeWordButton = findViewById(R.id.searchWholeWord)
        searchRegexButton = findViewById(R.id.searchRegex)
        searchError = findViewById(R.id.searchError)
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        // A document opened from another app must be visible immediately; an
        // open bottom sheet would otherwise stay on top of the new tab.
        navSheet?.dismiss()
        displaySheet?.dismiss()
        tabsSheet?.dismiss()
        handleIntent(intent)
        refreshUi()
    }

    override fun onResume() {
        super.onResume()
        updateBackCallback()
        // Only verify that the SAF tree grant is still held. Re-scanning here
        // would undo the directory cache on every unlock / app switch.
        verifyTreeAccess()
    }

    override fun onPause() {
        saveActiveScroll()
        flushSessionSave()
        super.onPause()
    }

    override fun onDestroy() {
        navSheet?.dismiss()
        tabsSheet?.dismiss()
        displaySheet?.dismiss()
        displaySheet = null
        renderExecutor.shutdownNow()
        // `onPause` で投入したセッション保存を `shutdownNow` で捨てないように、
        // 専用 executor は猶予付きで停止する。
        shutdownGracefully(sessionExecutor, SESSION_SHUTDOWN_TIMEOUT_MS)
        ioExecutor.shutdownNow()
        mainHandler.removeCallbacksAndMessages(null)
        if (::webView.isInitialized) {
            // Detach before destroying so the WebView's internal views are torn
            // down while its parent still exists (destroying an attached
            // WebView is undefined behaviour on some OEM WebView builds).
            (webView.parent as? ViewGroup)?.removeView(webView)
            webView.removeJavascriptInterface("QmdvClipboard")
            webView.removeJavascriptInterface("QmdvHost")
            webView.removeJavascriptInterface("QmdvAndroid")
            webView.stopLoading()
            webView.webViewClient = WebViewClientCompat()
            webView.destroy()
        }
        super.onDestroy()
    }

    /** Let [executor] drain its queue, interrupting it only after [timeoutMs]. */
    private fun shutdownGracefully(executor: ExecutorService, timeoutMs: Long) {
        executor.shutdown()
        try {
            if (!executor.awaitTermination(timeoutMs, TimeUnit.MILLISECONDS)) {
                executor.shutdownNow()
            }
        } catch (_: InterruptedException) {
            executor.shutdownNow()
            Thread.currentThread().interrupt()
        }
    }

    override fun onConfigurationChanged(newConfig: Configuration) {
        super.onConfigurationChanged(newConfig)
        if (themeMode == ThemeMode.SYSTEM) {
            darkTheme = isDarkFor(themeMode)
        }
        // `uiMode` is handled in-place (the manifest keeps the Activity), so
        // existing views keep their inflated colors; re-apply the palette.
        applyChromeTheme()
        applyThemeToPage()
    }

    // ------------------------------------------------------------------
    // Menu
    // ------------------------------------------------------------------

    override fun onCreateOptionsMenu(menu: Menu): Boolean {
        menuInflater.inflate(R.menu.main_menu, menu)
        tintMenuIcons(menu)
        return true
    }

    override fun onPrepareOptionsMenu(menu: Menu): Boolean {
        tintMenuIcons(menu)
        return super.onPrepareOptionsMenu(menu)
    }

    override fun onOptionsItemSelected(item: MenuItem): Boolean {
        when (item.itemId) {
            R.id.action_search -> {
                openSearch()
                return true
            }
            R.id.action_reload -> {
                reloadActive()
                return true
            }
            R.id.action_about -> {
                val version = NativeBridge.versionOrNull() ?: "native library unavailable"
                Toast.makeText(this, "qmdv $version", Toast.LENGTH_LONG).show()
                return true
            }
        }
        return super.onOptionsItemSelected(item)
    }

    private fun tintMenuIcons(menu: Menu) {
        if (!::toolbar.isInitialized) {
            return
        }
        val color = currentPalette().text
        for (index in 0 until menu.size()) {
            val item = menu.getItem(index)
            val icon = item.icon ?: continue
            val wrapped = DrawableCompat.wrap(icon.mutate())
            DrawableCompat.setTint(wrapped, color)
            item.icon = wrapped
        }
        toolbar.overflowIcon?.let { overflow ->
            val wrapped = DrawableCompat.wrap(overflow.mutate())
            DrawableCompat.setTint(wrapped, color)
            toolbar.overflowIcon = wrapped
        }
    }

    // ------------------------------------------------------------------
    // Setup
    // ------------------------------------------------------------------

    private fun setupInsets() {
        ViewCompat.setOnApplyWindowInsetsListener(rootLayout) { _, insets ->
            val barInsets = insets.getInsets(WindowInsetsCompat.Type.systemBars())
            val cutout = insets.getInsets(WindowInsetsCompat.Type.displayCutout())
            val ime = insets.getInsets(WindowInsetsCompat.Type.ime())
            // Remember the vertical system insets: with the chrome hidden the
            // page fills the bars' former space but must still stay out of the
            // status bar, punch-hole cutout and gesture/navigation area.
            contentTopInset = maxOf(barInsets.top, cutout.top)
            contentBottomInset = maxOf(barInsets.bottom, ime.bottom)
            // Keep the chrome clear of the punch-hole in landscape while the
            // window itself still draws edge-to-edge.
            mainContent.setPadding(
                maxOf(barInsets.left, cutout.left),
                0,
                maxOf(barInsets.right, cutout.right),
                0
            )
            appBarLayout.setPadding(
                0,
                maxOf(barInsets.top, cutout.top),
                0,
                0
            )
            bottomChrome.setPadding(
                0,
                0,
                0,
                maxOf(barInsets.bottom, ime.bottom)
            )
            // The WebView margins depend on these insets while chrome is hidden.
            // The bar paddings are applied by the same layout pass, so defer the
            // margin update until the new bar heights are measured.
            scheduleContentMargins()
            insets
        }
        ViewCompat.requestApplyInsets(rootLayout)
    }

    private fun setupWebView() {
        webView.settings.apply {
            javaScriptEnabled = true
            domStorageEnabled = false
            allowFileAccess = false
            allowContentAccess = false
            @Suppress("DEPRECATION")
            allowFileAccessFromFileURLs = false
            @Suppress("DEPRECATION")
            allowUniversalAccessFromFileURLs = false
            loadsImagesAutomatically = true
            // Never set `blockNetworkImage = true`: Blink drops every non-data:
            // image URL (including the local `https://appassets.androidplatform.net/
            // local-media/<token>` origin) before `shouldInterceptRequest` runs.
            // External origins stay blocked by `QmdvWebViewClient`'s 403 for
            // non-appassets hosts (only the validated `/remote-media/` proxy
            // handler may reach the network, and only when enabled).
            blockNetworkImage = false
            builtInZoomControls = true
            displayZoomControls = false
            setSupportZoom(true)
            useWideViewPort = true
            loadWithOverviewMode = true
            mixedContentMode = WebSettings.MIXED_CONTENT_NEVER_ALLOW
            javaScriptCanOpenWindowsAutomatically = false
            mediaPlaybackRequiresUserGesture = true
            cacheMode = WebSettings.LOAD_DEFAULT
            textZoom = textZoomPercent
        }
        // The Markdown/code copy buttons call `window.QmdvClipboard.copy(...)`;
        // only that one method is exposed to the page.
        webView.addJavascriptInterface(ClipboardBridge(this), "QmdvClipboard")
        // The Mermaid lightbox reports open/close so Android back can close it.
        webView.addJavascriptInterface(LightboxBridge(), "QmdvHost")
        // Editable task checkboxes + raw Markdown source copy bridge.
        webView.addJavascriptInterface(QmdvAndroidBridge(), "QmdvAndroid")
        webView.setBackgroundColor(pageBackground())
        webView.isLongClickable = true
        webView.isFocusable = true
        webView.webViewClient = QmdvWebViewClient()
        webView.setOnScrollChangeListener { _, _, scrollY, _, oldScrollY ->
            handleScrollForChrome(scrollY, oldScrollY)
        }
        webView.setFindListener(WebView.FindListener { activeMatch, total, _ ->
            // `activeMatch` is 0-based (-1 when nothing is active).
            searchCount.text = when {
                total <= 0 -> "0件"
                else -> "${(activeMatch + 1).coerceIn(1, total)}/$total"
            }
        })
    }

    private fun setupSearch() {
        searchPrev.setOnClickListener {
            if (pendingSearch.isNotEmpty()) {
                suppressChromeAutoHide()
                stepSearch(forward = false)
            }
        }
        searchNext.setOnClickListener {
            if (pendingSearch.isNotEmpty()) {
                suppressChromeAutoHide()
                stepSearch(forward = true)
            }
        }
        searchCaseSensitiveButton.addOnCheckedChangeListener { _, isChecked ->
            searchCaseSensitive = isChecked
            runSearch(pendingSearch)
        }
        searchWholeWordButton.addOnCheckedChangeListener { _, isChecked ->
            searchWholeWord = isChecked
            runSearch(pendingSearch)
        }
        searchRegexButton.addOnCheckedChangeListener { _, isChecked ->
            searchRegex = isChecked
            runSearch(pendingSearch)
        }
        searchClear.setOnClickListener {
            setSearchTextSilently("")
            pendingSearch = ""
            runSearch("")
            searchInput.requestFocus()
        }
        searchClose.setOnClickListener { closeSearch() }
        searchInput.setOnEditorActionListener { _, actionId, event ->
            val submitted = actionId == EditorInfo.IME_ACTION_SEARCH ||
                (event != null && event.action == KeyEvent.ACTION_DOWN &&
                    event.keyCode == KeyEvent.KEYCODE_ENTER)
            if (submitted) {
                pendingSearch = searchInput.text.toString()
                runSearch(pendingSearch)
                hideKeyboard()
                true
            } else {
                false
            }
        }
        searchInput.addTextChangedListener(object : TextWatcher {
            override fun beforeTextChanged(s: CharSequence?, start: Int, count: Int, after: Int) = Unit
            override fun onTextChanged(s: CharSequence?, start: Int, before: Int, count: Int) = Unit
            override fun afterTextChanged(s: Editable?) {
                // Programs (tab switch / open) must not be mistaken for typing.
                if (suppressSearchWatcher) {
                    return
                }
                val query = s?.toString().orEmpty()
                searchDebounce?.let { mainHandler.removeCallbacks(it) }
                val runnable = Runnable {
                    pendingSearch = query
                    runSearch(query)
                }
                searchDebounce = runnable
                mainHandler.postDelayed(runnable, 250)
            }
        })
    }

    private fun setupBottomBar() {
        bottomNavButton.setOnClickListener { showNavigationSheet(navMode) }
        bottomOpenButton.setOnClickListener {
            openDocumentLauncher.launch(arrayOf("*/*", "image/*"))
        }
        // One-tap shortcut straight to the "最近" segment of the nav sheet.
        bottomRecentButton.setOnClickListener {
            showNavigationSheet(DrawerMode.RECENT)
        }
        bottomSearchButton.setOnClickListener { openSearch() }
        bottomDisplayButton.setOnClickListener { showDisplaySettingsSheet() }
        bottomTabsButton.setOnClickListener { showTabsSheet() }
    }

    private fun setupBackNavigation() {
        // Disabled by default: the system owns the back gesture unless a
        // transient UI (the search field / Mermaid lightbox) needs it first.
        val callback = object : OnBackPressedCallback(false) {
            override fun handleOnBackPressed() {
                when {
                    lightboxOpen -> closeLightbox()
                    searchBar.visibility == View.VISIBLE -> closeSearch()
                    else -> {
                        isEnabled = false
                        onBackPressedDispatcher.onBackPressed()
                    }
                }
            }
        }
        backCallback = callback
        onBackPressedDispatcher.addCallback(this, callback)
    }

    private fun updateBackCallback() {
        // Never intercept back just because a document is open: closing tabs
        // is an explicit action in the tab sheet, not a side effect of back.
        backCallback?.isEnabled =
            lightboxOpen || searchBar.visibility == View.VISIBLE
    }

    /** Close the page-local Mermaid lightbox (no-op when it is already closed). */
    private fun closeLightbox() {
        lightboxOpen = false
        webView.evaluateJavascript(
            "(function(){try{if(window.qmdvCloseLightbox){" +
                "return window.qmdvCloseLightbox();}}catch(e){}return false;})()",
            null
        )
        updateBackCallback()
    }

    // ------------------------------------------------------------------
    // Tabs
    // ------------------------------------------------------------------

    /** Safe static error page shown after a renderer crash on the active tab. */
    private fun guardedCrashPage(): String = messagePage(
        "表示できませんでした",
        "前回の表示で問題が発生したため、このタブを自動で再読み込みしませんでした。再読み込みから再試行できます。",
        if (darkTheme) "dark" else "light"
    )

    private fun ensureWelcomeTab(guardedKey: String? = null) {
        if (tabs.isNotEmpty()) {
            return
        }
        val tab = DocTab(
            id = nextTabId++,
            uri = null,
            assetName = WELCOME_ASSET,
            name = "ようこそ",
            html = null,
            toc = emptyList(),
            scrollY = 0,
            searchQuery = "",
            renderToken = 0,
            renderedDark = darkTheme
        )
        if (guardedKey != null && crashGuardKey(tab) == guardedKey) {
            // The Welcome asset itself killed the renderer: show the static
            // error page instead of loading (and crashing) it again.
            tab.html = guardedCrashPage()
            tab.toc = emptyList()
            tab.renderedDark = darkTheme
        }
        tabs.add(tab)
        activeIndex = 0
        showTab(tab)
    }

    private fun openUri(uri: Uri) {
        val scheme = uri.scheme?.lowercase(Locale.ROOT)
        if (scheme != "content") {
            // `file://` and every other scheme are refused: SAF `content://`
            // grants are the only documents this app may read.
            Toast.makeText(
                this,
                "content:// のファイルのみ開けます（${scheme ?: "不明"} は拒否）",
                Toast.LENGTH_LONG
            ).show()
            return
        }
        saveActiveScroll()
        val name = SafDocumentHelper.displayName(contentResolver, uri) ?: "document"
        recordRecent(uri, name)
        val existing = tabs.indexOfFirst { it.uri == uri }
        if (existing >= 0) {
            selectTab(existing)
            scheduleSessionSave()
            return
        }
        // Opening a different file is an explicit action; drop a guard left by
        // an earlier crash in another tab.
        crashGuard.clearUnless(uri.toString())
        val tab = DocTab(
            id = nextTabId++,
            uri = uri,
            assetName = null,
            name = name,
            html = null,
            toc = emptyList(),
            scrollY = 0,
            searchQuery = "",
            renderToken = 0,
            renderedDark = darkTheme
        )
        // The built-in Welcome tab is a placeholder for "nothing opened yet".
        // Opening the first real document replaces it instead of leaving a
        // second, useless tab behind.
        val onlyWelcome = tabs.size == 1 &&
            tabs[0].uri == null &&
            tabs[0].assetName == WELCOME_ASSET
        if (onlyWelcome) {
            tabs[0] = tab
            activeIndex = 0
        } else {
            tabs.add(tab)
            activeIndex = tabs.lastIndex
        }
        supportActionBar?.title = name
        showTab(tab)
        refreshUi()
        scheduleSessionSave()
    }

    private fun selectTab(index: Int) {
        if (index !in tabs.indices) {
            return
        }
        if (index != activeIndex) {
            saveActiveScroll()
            activeIndex = index
            showTab(tabs[index])
        }
        refreshUi()
        scheduleSessionSave()
    }

    private fun closeTab(index: Int, allowUndo: Boolean = false) {
        if (index !in tabs.indices) {
            return
        }
        if (tabs.size <= 1) {
            Toast.makeText(this, R.string.last_tab_cannot_close, Toast.LENGTH_SHORT).show()
            return
        }
        // A second close replaces the undo target: commit the previous one and
        // dismiss its Snackbar first so a stale Undo cannot resurrect the old tab.
        if (pendingClose != null) {
            commitPendingClose()
        }
        val wasActive = index == activeIndex
        if (wasActive) {
            saveActiveScroll()
        }
        val removed = tabs.removeAt(index)
        if (!allowUndo) {
            crashGuard.clearIf(crashGuardKey(removed))
        }
        // Keep the closed tab's image tokens pinned for the undo window.
        pendingClose = if (allowUndo) PendingClose(removed, index, wasActive) else null
        syncPinnedLocalMedia()
        when {
            index < activeIndex -> activeIndex -= 1
            index == activeIndex -> activeIndex = activeIndex.coerceAtMost(tabs.lastIndex)
        }
        refreshUi()
        if (wasActive) {
            showTab(tabs[activeIndex])
        }
        if (allowUndo) {
            showUndoTabSnackbar()
        }
        scheduleSessionSave()
    }

    private fun restoreClosedTab() {
        val pending = pendingClose ?: return
        pendingClose = null
        activeCloseSnackbar = null
        if (tabs.any { it.id == pending.tab.id }) {
            return
        }
        val index = pending.index.coerceIn(0, tabs.size)
        if (!pending.wasActive) {
            // The closed tab was in the background: restore it in place while
            // keeping the currently visible tab (and its scroll position) as is.
            tabs.add(index, pending.tab)
            syncPinnedLocalMedia()
            if (index <= activeIndex) {
                activeIndex += 1
            }
            refreshUi()
            scheduleSessionSave()
            return
        }
        // Restoring the tab that was closed while active switches back to it.
        saveActiveScroll()
        tabs.add(index, pending.tab)
        syncPinnedLocalMedia()
        activeIndex = index
        refreshUi()
        showTab(pending.tab)
        scheduleSessionSave()
    }

    private fun closeOtherTabs() {
        closeOtherTabsKeeping(activeIndex)
    }

    /** Close every tab except [index], which becomes the active tab. */
    private fun closeOtherTabsKeeping(index: Int) {
        val keep = tabs.getOrNull(index) ?: return
        if (tabs.size <= 1) {
            return
        }
        if (pendingClose != null) {
            commitPendingClose()
        }
        tabs.filter { it !== keep }.forEach { crashGuard.clearIf(crashGuardKey(it)) }
        saveActiveScroll()
        tabs.clear()
        tabs.add(keep)
        syncPinnedLocalMedia()
        activeIndex = 0
        refreshUi()
        showTab(keep)
        scheduleSessionSave()
    }

    private fun reloadTab(index: Int) {
        if (index !in tabs.indices) {
            return
        }
        if (index != activeIndex) {
            selectTab(index)
        }
        reloadActive()
    }

    private fun copyTabName(index: Int) {
        val name = tabs.getOrNull(index)?.name ?: return
        ClipboardBridge.copyToClipboard(this, name)
    }

    /**
     * Long-press menu on a tab row. The pressed tab is tracked by id, so an
     * action still targets the right tab if the list changed while the popup
     * was open.
     */
    private fun showTabRowMenu(anchor: View, index: Int) {
        val tab = tabs.getOrNull(index) ?: return
        val tabId = tab.id
        val popup = PopupMenu(anchor.context, anchor)
        popup.menuInflater.inflate(R.menu.tab_row_menu, popup.menu)
        popup.setOnMenuItemClickListener { item ->
            val current = tabs.indexOfFirst { it.id == tabId }
            if (current < 0) {
                return@setOnMenuItemClickListener false
            }
            when (item.itemId) {
                R.id.tabMenuClose -> {
                    closeTab(current, allowUndo = true)
                    true
                }
                R.id.tabMenuCloseOthers -> {
                    closeOtherTabsKeeping(current)
                    true
                }
                R.id.tabMenuCopyName -> {
                    copyTabName(current)
                    true
                }
                R.id.tabMenuReload -> {
                    reloadTab(current)
                    true
                }
                else -> false
            }
        }
        popup.show()
    }

    private fun showUndoTabSnackbar() {
        val dialog = tabsSheet
        val root = dialog?.findViewById<View>(R.id.tabsSheetRoot)
        if (root == null) {
            // No snackbar can be shown: the close is already committed.
            commitPendingClose()
            return
        }
        val captured = pendingClose ?: return
        val snackbar = Snackbar.make(root, R.string.tab_closed, Snackbar.LENGTH_LONG)
            .setAction(R.string.undo) {
                // Only Undo for the still-current close may restore its tab.
                if (pendingClose === captured) {
                    restoreClosedTab()
                }
            }
            .addCallback(object : Snackbar.Callback() {
                override fun onDismissed(transientBottomBar: Snackbar?, event: Int) {
                    if (activeCloseSnackbar === transientBottomBar) {
                        activeCloseSnackbar = null
                    }
                    if (pendingClose === captured) {
                        pendingClose = null
                        // The undo window expired: the close is final.
                        crashGuard.clearIf(crashGuardKey(captured.tab))
                        syncPinnedLocalMedia()
                    }
                }
            })
        activeCloseSnackbar = snackbar
        snackbar.show()
    }

    /** Commit a pending tab close once its undo window has expired. */
    private fun commitPendingClose() {
        val pending = pendingClose
        val snackbar = activeCloseSnackbar
        activeCloseSnackbar = null
        pendingClose = null
        snackbar?.dismiss()
        if (pending != null) {
            // The removal is final now: drop the closed tab's crash guard.
            crashGuard.clearIf(crashGuardKey(pending.tab))
            syncPinnedLocalMedia()
        }
    }

    private fun refreshUi() {
        supportActionBar?.title =
            tabs.getOrNull(activeIndex)?.name ?: getString(R.string.app_name)
        updateTabsLabel()
        updateOutline()
        refreshTabsSheet()
    }

    private fun updateTabsLabel() {
        if (::bottomTabsButton.isInitialized) {
            bottomTabsButton.text = getString(R.string.bottom_tabs, tabs.size)
        }
    }

    private fun showTab(tab: DocTab) {
        showChrome()
        // The previous page's lightbox is gone once another tab is shown.
        lightboxOpen = false
        updateBackCallback()
        if (isPageAlreadyDisplayed(tab)) {
            // Same tab, same cached HTML, same theme: reloading would reset
            // scroll/search and re-parse the whole document for no reason.
            return
        }
        // A tab whose render previously crashed the renderer must never be
        // auto-rendered again (its cached HTML may have been evicted); show the
        // static error page instead. Explicit reload clears the guard first.
        if (crashGuard.isGuarded(crashGuardKey(tab))) {
            displayGuardedCrashPage(tab)
            return
        }
        touchTab(tab)
        if (tab.html == null) {
            tab.renderedDark = darkTheme
            val placeholder = placeholderHtml("読み込み中…", tab.name, jsThemeName())
            // Keep `html` null while the placeholder is displayed: writing the
            // placeholder into the cache would make a later tab switch believe
            // the real document is ready and permanently show "読み込み中…".
            showingPlaceholder = true
            pendingScroll = tab.scrollY
            pendingSearch = tab.searchQuery
            setSearchTextSilently(tab.searchQuery)
            loadPage(placeholder, placeholder = true)
            markPageDisplayed(tab, html = null, placeholder = true)
            renderTab(tab)
            return
        }
        val cached = tab.html ?: return
        // A load is still in flight until `onPageFinished`; keep scroll saves
        // from copying the previous page's position into this tab.
        showingPlaceholder = true
        // A cached page is ready immediately: never leave a stale loading bar.
        finishLoading()
        pendingScroll = tab.scrollY
        pendingSearch = tab.searchQuery
        setSearchTextSilently(tab.searchQuery)
        // Cached HTML was rendered with whatever theme was active then. Patch
        // only the root `data-theme` so switching back to the tab does not
        // flash the old palette before `qmdvApplyTheme` runs.
        loadPage(rethemeCachedHtml(cached), placeholder = false)
        markPageDisplayed(tab, html = cached, placeholder = false)
    }

    /**
     * Show the static crash-guard error page for [tab] without invoking the
     * renderer. Cache it like any other page so tab switches stay idempotent.
     */
    private fun displayGuardedCrashPage(tab: DocTab) {
        val page = guardedCrashPage()
        tab.html = page
        tab.toc = emptyList()
        tab.renderedDark = darkTheme
        tab.localMediaTokens = emptySet()
        tab.remoteMediaTokens = emptySet()
        touchTab(tab)
        trimTabHtmlCache()
        showingPlaceholder = true
        finishLoading()
        pendingScroll = tab.scrollY
        pendingSearch = tab.searchQuery
        setSearchTextSilently(tab.searchQuery)
        loadPage(rethemeCachedHtml(page), placeholder = false)
        markPageDisplayed(tab, html = page, placeholder = false)
    }

    /**
     * True when the WebView already shows [tab] with the same cached HTML and
     * the same theme, so `showTab` must not call `loadDataWithBaseURL` again.
     */
    private fun isPageAlreadyDisplayed(tab: DocTab): Boolean {
        if (tab.id != displayedTabId || displayedTheme != jsThemeName()) {
            return false
        }
        return if (displayedPlaceholder) {
            tab.html == null
        } else {
            tab.html != null && tab.html === displayedHtml
        }
    }

    private fun markPageDisplayed(tab: DocTab, html: String?, placeholder: Boolean) {
        displayedTabId = tab.id
        displayedHtml = html
        displayedTheme = jsThemeName()
        displayedPlaceholder = placeholder
        activeSourceUtf8 = if (placeholder || !tab.isMarkdownDoc) null else tab.sourceUtf8Bytes
    }

    /**
     * Load [html] with a per-load token in the base URL. `onPageFinished` uses
     * the token to ignore stale finishes (a slow tab switch) and the loading
     * placeholder's finish.
     */
    private fun loadPage(html: String, placeholder: Boolean) {
        val token = ++pageLoadSequence
        requestedPageToken = token
        pageIsPlaceholder = placeholder
        // Pass the same tokenized URL as baseUrl and historyUrl. With a null
        // historyUrl the WebView reports "about:blank" to onPageFinished, so
        // the token would never match and restored scroll/search would be lost.
        val pageUrl = "$BASE_URL?$LOAD_TOKEN_PARAM=$token"
        webView.loadDataWithBaseURL(pageUrl, html, "text/html", "utf-8", pageUrl)
    }

    /** Bump [DocTab.accessSeq] so the HTML LRU orders tabs activity-wide. */
    private fun touchTab(tab: DocTab) {
        tab.accessSeq = ++accessSequence
    }

    /**
     * Rewrite only the root `<html … data-theme="…">` attribute. The CSS
     * selectors (`html[data-theme="dark"] …`) must keep every palette entry.
     */
    private fun rethemeCachedHtml(html: String): String {
        val match = HTML_THEME_ATTRIBUTE.find(html) ?: return html
        val valueStart = match.groups[1]!!.range.last + 1
        val valueEnd = match.groups[2]!!.range.first
        val theme = jsThemeName()
        // Most tab switches happen within the same theme; returning the same
        // String avoids copying a potentially multi-megabyte cached page.
        if (valueEnd - valueStart == theme.length &&
            html.regionMatches(valueStart, theme, 0, theme.length)
        ) {
            return html
        }
        return html.substring(0, match.range.first) +
            match.groupValues[1] +
            theme +
            match.groupValues[2] +
            html.substring(match.range.last + 1)
    }

    private fun saveActiveScroll() {
        // The placeholder page is not the document: saving its scrollY would
        // overwrite the reading position with 0.
        if (!::webView.isInitialized || showingPlaceholder) {
            return
        }
        tabs.getOrNull(activeIndex)?.let { tab ->
            tab.scrollY = webView.scrollY.coerceAtLeast(0)
        }
    }

    /**
     * Keep every token registered while rendering a cached/open tab pinned in
     * [localMediaStore] and [remoteMediaStore] so LRU registration churn from
     * other tabs never breaks images in a cached page. Uses the exact
     * [DocTab.localMediaTokens] / [DocTab.remoteMediaTokens] sets, never
     * scanning HTML text, so literal token text in a document cannot pin or
     * keep arbitrary tokens alive. Called whenever the HTML cache changes.
     */
    private fun syncPinnedLocalMedia() {
        val tokens = HashSet<String>()
        val remoteTokens = HashSet<String>()
        for (tab in tabs) {
            if (tab.html == null) {
                continue
            }
            tokens.addAll(tab.localMediaTokens)
            remoteTokens.addAll(tab.remoteMediaTokens)
        }
        // A closed tab waiting in the undo window still owns cached HTML, so
        // its image tokens must stay pinned until the close is undone or
        // committed (otherwise Undo restores a page with broken 403 images).
        pendingClose?.tab?.let { tab ->
            if (tab.html != null) {
                tokens.addAll(tab.localMediaTokens)
                remoteTokens.addAll(tab.remoteMediaTokens)
            }
        }
        localMediaStore.setPinned(tokens)
        remoteMediaStore.setPinned(remoteTokens)
    }

    /**
     * Keep a bounded HTML cache: at most [MAX_CACHED_TAB_HTML] pages and
     * [MAX_CACHED_TAB_HTML_CHARS] characters in total. The active tab is never
     * evicted. Recency is the activity-wide [DocTab.accessSeq], not the
     * per-tab `renderToken` (which restarts at 1 for every tab and used to
     * evict a newly opened tab immediately).
     */
    private fun trimTabHtmlCache() {
        val active = tabs.getOrNull(activeIndex)
        val evictable = tabs
            .filter {
                it.html != null &&
                    it !== active &&
                    !crashGuard.isGuarded(crashGuardKey(it))
            }
            .sortedBy { it.accessSeq }
        var count = tabs.count { it.html != null }
        var chars = tabs.sumOf { (it.html?.length ?: 0).toLong() }
        for (tab in evictable) {
            if (count <= MAX_CACHED_TAB_HTML && chars <= MAX_CACHED_TAB_HTML_CHARS) {
                break
            }
            chars -= (tab.html?.length ?: 0).toLong()
            count -= 1
            tab.html = null
            tab.localMediaTokens = emptySet()
            tab.remoteMediaTokens = emptySet()
            tab.sourceUtf8Bytes = null
        }
        syncPinnedLocalMedia()
    }

    // ------------------------------------------------------------------
    // Rendering
    // ------------------------------------------------------------------

    /**
     * Show the thin loading bar only when a render is still running after
     * [LOADING_BAR_DELAY_MS]; cached pages and small files never flash it.
     */
    private fun beginLoading() {
        cancelLoadingTimer()
        val token = ++loadingToken
        val runnable = Runnable {
            if (token != loadingToken || isFinishing || isDestroyed) {
                return@Runnable
            }
            loadingRunnable = null
            loadingProgress.visibility = View.VISIBLE
        }
        loadingRunnable = runnable
        mainHandler.postDelayed(runnable, LOADING_BAR_DELAY_MS)
    }

    private fun finishLoading() {
        loadingToken++
        cancelLoadingTimer()
        if (::loadingProgress.isInitialized) {
            loadingProgress.visibility = View.GONE
        }
    }

    private fun cancelLoadingTimer() {
        loadingRunnable?.let { mainHandler.removeCallbacks(it) }
        loadingRunnable = null
    }

    private data class RenderedTabPayload(
        val html: String,
        val toc: List<TocItem>,
        val isMarkdownDoc: Boolean,
        val sourceUtf8Bytes: ByteArray?,
        val reservedLocalTokens: List<String>,
        val reservedRemoteTokens: List<String>
    )

    private fun renderTab(tab: DocTab) {
        // Guarded tabs are never auto-rendered, even if a caller reaches
        // renderTab directly. Explicit reload clears the guard before calling.
        if (crashGuard.isGuarded(crashGuardKey(tab))) {
            displayGuardedCrashPage(tab)
            return
        }
        beginLoading()
        val token = ++tab.renderToken
        val generation = cacheGeneration
        val themeName = jsThemeName()
        val dark = themeName != "light"
        val treeRootSnapshot = treeRoot
        val remoteImagesEnabled = loadRemoteImages
        val tabWidthSnapshot = tabWidth
        renderExecutor.execute {
            val payload = renderTabPayload(
                tab = tab,
                themeName = themeName,
                dark = dark,
                treeRootSnapshot = treeRootSnapshot,
                remoteImagesEnabled = remoteImagesEnabled,
                tabWidthSnapshot = tabWidthSnapshot
            )
            runOnUiThread {
                applyRenderResult(tab, token, generation, dark, payload)
            }
        }
    }

    private fun renderTabPayload(
        tab: DocTab,
        themeName: String,
        dark: Boolean,
        treeRootSnapshot: DocumentFile?,
        remoteImagesEnabled: Boolean,
        tabWidthSnapshot: Int
    ): RenderedTabPayload {
        // Every registration in this render is atomically reserved in the
        // store (see LocalMediaStore.register) so LRU churn cannot evict a
        // token before the result is cached on the UI thread.
        val reservedTokens = ArrayList<String>()
        val reservedRemoteTokens = ArrayList<String>()
        val name = tab.name
        var html: String
        var toc: List<TocItem> = emptyList()
        var isMarkdownDoc = false
        var sourceUtf8Bytes: ByteArray? = null
        val renderMarkdownPayload = fun(text: String, name: String, truncated: Boolean): Triple<String, List<TocItem>, Pair<Boolean, ByteArray?>> {
            val json = NativeBridge.renderMarkdownJsonOrNull(text, dark, tabWidthSnapshot)
            val rendered = json?.let { runCatching { JSONObject(it) }.getOrNull() }
            val body = rendered?.optString("html").orEmpty()
            if (body.isEmpty()) {
                return Triple(plainPage(text, name, themeName, truncated), emptyList(), false to null)
            }
            val srcBytes = text.toByteArray(Charsets.UTF_8)
                .takeIf { it.size <= TaskAndSourceHelper.MAX_SOURCE_COPY_BYTES }
            val resolvedHtml = resolveMarkdownImagesInHtml(
                tab,
                body,
                treeRootSnapshot,
                reserveMedia = true,
                remoteEnabled = remoteImagesEnabled,
                onMediaToken = { reservedTokens.add(it) },
                onRemoteToken = { reservedRemoteTokens.add(it) }
            )
            return Triple(resolvedHtml, parseToc(rendered), true to srcBytes)
        }
        try {
            val imageMime = detectImageMime(tab, name)
            if (imageMime != null) {
                html = renderImageTabInternal(
                    tab,
                    name,
                    imageMime,
                    themeName,
                    reserveMedia = true,
                    onMediaToken = { reservedTokens.add(it) }
                )
            } else {
                val read = readTabBytes(tab)
                    ?: throw IllegalStateException("ファイルを読み込めませんでした")
                val bytes = read.bytes
                if (SafDocumentHelper.isProbablyBinary(bytes)) {
                    html = messagePage(
                        "バイナリファイル",
                        "${name}（${bytes.size} バイト）は表示できません",
                        themeName
                    )
                } else {
                    val text = TaskAndSourceHelper.decodeUtf8StripBom(bytes)
                    // Asset pages (welcome.md) keep a display name without an
                    // extension; classify by the asset file name in that case.
                    if (SafDocumentHelper.isMarkdownName(tab.assetName ?: name)) {
                        val (mdHtml, mdToc, docMeta) = renderMarkdownPayload(text, name, read.truncated)
                        html = mdHtml
                        toc = mdToc
                        isMarkdownDoc = docMeta.first
                        sourceUtf8Bytes = docMeta.second
                    } else {
                        html = NativeBridge.renderCodeHtmlOrNull(
                            text,
                            name,
                            dark,
                            tabWidthSnapshot
                        ) ?: plainPage(text, name, themeName, read.truncated)
                    }
                }
            }
        } catch (error: Throwable) {
            html = messagePage("表示できませんでした", error.message ?: name, themeName)
        }
        return RenderedTabPayload(
            html = html,
            toc = toc,
            isMarkdownDoc = isMarkdownDoc,
            sourceUtf8Bytes = sourceUtf8Bytes,
            reservedLocalTokens = reservedTokens.toList(),
            reservedRemoteTokens = reservedRemoteTokens.toList()
        )
    }

    private fun applyRenderResult(
        tab: DocTab,
        token: Int,
        generation: Int,
        dark: Boolean,
        payload: RenderedTabPayload
    ) {
        val releaseReservations = {
            localMediaStore.release(payload.reservedLocalTokens)
            remoteMediaStore.release(payload.reservedRemoteTokens)
        }
        if (isFinishing || isDestroyed ||
            tab.renderToken != token ||
            tabs.none { it.id == tab.id } ||
            generation != cacheGeneration
        ) {
            releaseReservations()
            return
        }
        // Defensive verification: never cache or show HTML whose injected
        // `/local-media/<token>` or `/remote-media/<token>` references no
        // longer resolve.
        if (payload.reservedLocalTokens.any { localMediaStore.get(it) == null } ||
            payload.reservedRemoteTokens.any { remoteMediaStore.get(it) == null }
        ) {
            releaseReservations()
            if (!isFinishing && !isDestroyed && generation == cacheGeneration) {
                renderTab(tab)
            }
            return
        }
        tab.html = payload.html
        tab.localMediaTokens = payload.reservedLocalTokens.toSet()
        tab.remoteMediaTokens = payload.reservedRemoteTokens.toSet()
        tab.toc = payload.toc
        tab.renderedDark = dark
        tab.isMarkdownDoc = payload.isMarkdownDoc
        tab.sourceUtf8Bytes = payload.sourceUtf8Bytes
        crashGuard.clearIf(crashGuardKey(tab))
        touchTab(tab)
        trimTabHtmlCache()
        // trimTabHtmlCache has pinned every token of this cached page;
        // release the in-flight reservations now that they are pinned.
        releaseReservations()
        if (tabs.getOrNull(activeIndex)?.id == tab.id) {
            finishLoading()
            showingPlaceholder = true
            pendingScroll = tab.scrollY
            pendingSearch = tab.searchQuery
            setSearchTextSilently(tab.searchQuery)
            loadPage(rethemeCachedHtml(payload.html), placeholder = false)
            markPageDisplayed(tab, html = payload.html, placeholder = false)
        }
        refreshUi()
    }

    private fun reloadActive() {
        val tab = tabs.getOrNull(activeIndex) ?: return
        // Explicit user reload lifts the crash guard for this tab; if it still
        // crashes, onRenderProcessGone marks it again.
        crashGuard.clearIf(crashGuardKey(tab))
        tab.scrollY = 0
        renderTab(tab)
    }

    private fun readTabBytes(tab: DocTab): LimitedRead? {
        val asset = tab.assetName
        if (asset != null) {
            return assets.open(asset).use { SafDocumentHelper.readLimited(it) }
        }
        val uri = tab.uri ?: return null
        return contentResolver.openInputStream(uri)?.use { SafDocumentHelper.readLimited(it) }
    }

    // ------------------------------------------------------------------
    // Images (standalone viewer + local Markdown images)
    // ------------------------------------------------------------------

    /** Detect supported image documents by file extension first, then MIME. */
    private fun detectImageMime(tab: DocTab, name: String): String? {
        imageMimeForName(name)?.let { return it }
        val uri = tab.uri ?: return null
        return normalizeImageMime(runCatching { contentResolver.getType(uri) }.getOrNull())
    }

    private fun localMediaUrl(token: String): String = "https://$ASSET_HOST/local-media/$token"

    private fun remoteMediaUrl(token: String): String =
        "https://$ASSET_HOST$REMOTE_MEDIA_PATH_PREFIX$token"

    private data class ImageDocumentInfo(
        val sizeBytes: Long,
        val width: Int?,
        val height: Int?
    )

    private fun renderImageTab(tab: DocTab, name: String, mime: String, theme: String): String =
        renderImageTabInternal(
            tab,
            name,
            mime,
            theme,
            reserveMedia = false,
            onMediaToken = {}
        )

    private fun renderImageTabInternal(
        tab: DocTab,
        name: String,
        mime: String,
        theme: String,
        reserveMedia: Boolean,
        onMediaToken: (String) -> Unit
    ): String {
        val uri = tab.uri ?: return messagePage("表示できませんでした", name, theme)
        val info = readImageInfo(uri, mime)
        imageLimitError(info.sizeBytes, info.width, info.height)?.let { reason ->
            return messagePage("表示できませんでした", "$name: $reason", theme)
        }
        val token = localMediaStore.register(uri, mime, reserve = reserveMedia)
        onMediaToken(token)
        return buildImageViewerPage(
            theme = theme,
            name = name,
            imageUrl = localMediaUrl(token),
            meta = formatImageMeta(info.sizeBytes, info.width, info.height),
            pageVars = pageStyleVars(),
            themeScript = themeScript(),
            toggleActualLabel = getString(R.string.image_viewer_toggle_actual),
            toggleFitLabel = getString(R.string.image_viewer_toggle_fit),
            hint = getString(R.string.image_viewer_hint),
            loadErrorLabel = getString(R.string.image_viewer_load_error)
        )
    }

    private fun readImageInfo(uri: Uri, mime: String): ImageDocumentInfo {
        val size = runCatching {
            DocumentFile.fromSingleUri(this, uri)?.length() ?: -1L
        }.getOrNull() ?: -1L
        // Already over the byte ceiling: skip decoding just to measure it.
        if (size > MAX_IMAGE_BYTES) {
            return ImageDocumentInfo(size, null, null)
        }
        val (width, height) = decodeImageDimensions(mime) {
            runCatching { contentResolver.openInputStream(uri) }.getOrNull()
        }
        return ImageDocumentInfo(sizeBytes = size, width = width, height = height)
    }

    private fun resolveMarkdownImagesInHtml(
        tab: DocTab,
        body: String,
        treeRootSnapshot: DocumentFile?,
        reserveMedia: Boolean,
        remoteEnabled: Boolean,
        onMediaToken: (String) -> Unit,
        onRemoteToken: (String) -> Unit
    ): String {
        if (!body.contains("qmdv-md-img")) {
            return body
        }
        var result = body
        // Local SAF images: resolve the tree root and document folder ONCE per
        // document, not once per image placeholder (a page can have hundreds).
        val imageContext = markdownImageContext(tab, treeRootSnapshot)
        if (imageContext != null) {
            val pixelBudget = PageImagePixelBudget()
            result = injectResolvedImages(result) { rawSrc ->
                val resolved = resolveMarkdownImage(imageContext, rawSrc)
                    ?: return@injectResolvedImages null
                // Reject oversized / pixel-bomb images and pages exceeding the
                // cumulative decoded-pixel budget before registering a token;
                // `null` leaves the styled placeholder instead of crashing WebView.
                val info = readImageInfo(resolved.uri, resolved.mimeType)
                if (imageLimitError(info.sizeBytes, info.width, info.height) != null ||
                    !pixelBudget.tryConsume(info.width, info.height)
                ) {
                    return@injectResolvedImages null
                }
                val token = localMediaStore.register(
                    resolved.uri,
                    resolved.mimeType,
                    reserve = reserveMedia
                )
                onMediaToken(token)
                localMediaUrl(token)
            }
        }
        // Remote images: register validated URLs as opaque tokens whose bytes
        // are fetched lazily by the `/remote-media/<token>` proxy handler.
        if (remoteEnabled) {
            result = injectRemoteImages(result) { rawSrc ->
                val token = remoteMediaStore.register(rawSrc, reserve = reserveMedia)
                    ?: return@injectRemoteImages null
                onRemoteToken(token)
                remoteMediaUrl(token)
            }
        }
        return result
    }

    private data class ResolvedMarkdownImage(val uri: Uri, val mimeType: String)

    private data class MarkdownImageContext(
        val root: DocumentFile,
        val baseSegments: List<String>
    )

    private fun markdownImageContext(
        tab: DocTab,
        treeRootSnapshot: DocumentFile?
    ): MarkdownImageContext? {
        val tabUri = tab.uri ?: return null
        val root = if (treeRootSnapshot != null &&
            SafDocumentHelper.sameTreeDocument(tabUri, treeRootSnapshot)
        ) {
            treeRootSnapshot
        } else {
            runCatching {
                SessionStore.treeUriOf(tabUri)?.let { DocumentFile.fromTreeUri(this, it) }
            }.getOrNull() ?: return null
        }
        val treeId = runCatching { DocumentsContract.getTreeDocumentId(tabUri) }.getOrNull()
            ?: SafDocumentHelper.treeIdOfDocument(root)
        val documentId = runCatching { DocumentsContract.getDocumentId(tabUri) }.getOrNull()
        return MarkdownImageContext(root, relativeFolderSegments(treeId, documentId))
    }

    private fun resolveMarkdownImage(
        context: MarkdownImageContext,
        rawSrc: String
    ): ResolvedMarkdownImage? {
        val segments = resolveRelativePath(context.baseSegments, rawSrc) ?: return null
        return navigateToImage(context.root, segments)
    }

    private fun sameTreeDocument(tabUri: Uri, root: DocumentFile): Boolean =
        SafDocumentHelper.sameTreeDocument(tabUri, root)

    private fun navigateToImage(
        root: DocumentFile,
        segments: List<String>
    ): ResolvedMarkdownImage? {
        var current = root
        for ((index, segment) in segments.withIndex()) {
            if (segment.isEmpty() || segment == "." || segment == "..") {
                return null
            }
            val child = runCatching { current.findFile(segment) }.getOrNull() ?: return null
            if (index == segments.lastIndex) {
                if (child.isDirectory) {
                    return null
                }
                val mime = imageMimeForName(segment)
                    ?: normalizeImageMime(runCatching { contentResolver.getType(child.uri) }.getOrNull())
                    ?: return null
                return ResolvedMarkdownImage(child.uri, mime)
            }
            if (!child.isDirectory) {
                return null
            }
            current = child
        }
        return null
    }

    /**
     * Bounded token -> allowed content URI handler for `/local-media/<token>`.
     * WebView-native formats stream directly (SVG is sanitized and served
     * with a restrictive CSP); non-native formats (TIFF / HEIC / unknown
     * `image/<subtype>`) are decoded within [MAX_IMAGE_BYTES] and
     * [MAX_IMAGE_EDGE] / [MAX_IMAGE_PIXELS] bounds and transcoded to PNG.
     */
    private inner class LocalMediaPathHandler : WebViewAssetLoader.PathHandler {
        override fun handle(path: String): WebResourceResponse? {
            val token = path.trimStart('/')
                .substringBefore('/')
                .substringBefore('?')
            if (token.isEmpty()) {
                return null
            }
            val entry = localMediaStore.get(token) ?: return null
            if (!isWebViewNativeImageMime(entry.mimeType)) {
                val raw = runCatching {
                    contentResolver.openInputStream(entry.uri)
                }.getOrNull() ?: return imageErrorResponse(404, "Not Found")
                val bytes = runCatching {
                    raw.use { input ->
                        BoundedInputStream(input, MAX_IMAGE_BYTES).use { it.readBytes() }
                    }
                }.getOrNull() ?: return imageErrorResponse(415, "Unsupported Media Type")
                val png = transcodeImageToPng(bytes)
                    ?: return imageErrorResponse(415, "Unsupported Media Type")
                return WebResourceResponse(
                    "image/png",
                    null,
                    200,
                    "OK",
                    mediaResponseHeaders(),
                    ByteArrayInputStream(png)
                )
            }
            if (normalizeImageMime(entry.mimeType) == "image/svg+xml") {
                val raw = runCatching {
                    contentResolver.openInputStream(entry.uri)
                }.getOrNull() ?: return imageErrorResponse(404, "Not Found")
                val bytes = runCatching {
                    raw.use { input ->
                        BoundedInputStream(input, MAX_REMOTE_SVG_BYTES).use { it.readBytes() }
                    }
                }.getOrNull() ?: return imageErrorResponse(415, "Unsupported Media Type")
                val sanitized = sanitizeSvg(String(bytes, Charsets.UTF_8))
                    .toByteArray(Charsets.UTF_8)
                if (sanitized.size.toLong() > MAX_REMOTE_SVG_BYTES) {
                    return imageErrorResponse(415, "Unsupported Media Type")
                }
                return WebResourceResponse(
                    "image/svg+xml",
                    "utf-8",
                    200,
                    "OK",
                    mediaResponseHeaders(includeSvgCsp = true),
                    ByteArrayInputStream(sanitized)
                )
            }
            val rawStream = runCatching {
                contentResolver.openInputStream(entry.uri)
            }.getOrNull() ?: return null
            // `DocumentFile.length()` is -1 for some providers; cap the stream
            // so a hostile / gigantic image cannot be streamed without bound.
            val stream = BoundedInputStream(rawStream, MAX_IMAGE_BYTES)
            return WebResourceResponse(
                entry.mimeType,
                null,
                200,
                "OK",
                mediaResponseHeaders(),
                stream
            )
        }
    }

    /** Shared security headers for local/remote media responses. */
    private fun mediaResponseHeaders(includeSvgCsp: Boolean = false): Map<String, String> {
        val headers = mutableMapOf(
            "Cache-Control" to "no-store",
            "X-Content-Type-Options" to "nosniff"
        )
        if (includeSvgCsp) {
            headers["Content-Security-Policy"] =
                "default-src 'none'; style-src 'unsafe-inline'; img-src data:"
        }
        return headers
    }

    /** Empty error response for missing or undecodable media (no crash). */
    private fun imageErrorResponse(statusCode: Int, reason: String): WebResourceResponse =
        WebResourceResponse(
            "text/plain",
            "utf-8",
            statusCode,
            reason,
            mapOf(
                "Cache-Control" to "no-store",
                "X-Content-Type-Options" to "nosniff"
            ),
            ByteArrayInputStream(ByteArray(0))
        )

    /**
     * Bounded token -> validated remote URL handler for `/remote-media/<token>`.
     * Only opaque tokens registered by the host resolve; the fetcher enforces
     * scheme, per-hop IP (SSRF), redirect, size, format and pixel limits, and
     * bytes come from a bounded in-memory LRU cache. Non-native formats are
     * transcoded to PNG through the same bounded decoder as local media.
     */
    private inner class RemoteMediaPathHandler : WebViewAssetLoader.PathHandler {
        override fun handle(path: String): WebResourceResponse? {
            if (!loadRemoteImages) {
                return null
            }
            val token = path.trimStart('/')
                .substringBefore('/')
                .substringBefore('?')
            if (token.isEmpty()) {
                return null
            }
            val entry = remoteMediaStore.get(token) ?: return null
            val image = remoteImageLoader.load(entry.url) ?: return null
            if (!isWebViewNativeImageMime(image.mimeType)) {
                val png = transcodeImageToPng(image.bytes)
                    ?: return imageErrorResponse(415, "Unsupported Media Type")
                return WebResourceResponse(
                    "image/png",
                    null,
                    200,
                    "OK",
                    mediaResponseHeaders(),
                    ByteArrayInputStream(png)
                )
            }
            val isSvg = normalizeImageMime(image.mimeType) == "image/svg+xml"
            return WebResourceResponse(
                image.mimeType,
                if (isSvg) "utf-8" else null,
                200,
                "OK",
                mediaResponseHeaders(includeSvgCsp = isSvg),
                ByteArrayInputStream(image.bytes)
            )
        }
    }

    private fun parseToc(json: JSONObject?): List<TocItem> {
        if (json == null) {
            return emptyList()
        }
        val array: JSONArray = json.optJSONArray("toc") ?: return emptyList()
        val items = ArrayList<TocItem>(array.length())
        for (index in 0 until array.length()) {
            val item = array.optJSONObject(index) ?: continue
            items.add(
                TocItem(
                    level = item.optInt("level", 1),
                    text = item.optString("text"),
                    slug = item.optString("slug")
                )
            )
        }
        return items
    }

    // ------------------------------------------------------------------
    // Theme
    // ------------------------------------------------------------------

    private fun isDarkFor(mode: ThemeMode): Boolean = when (mode) {
        ThemeMode.LIGHT -> false
        ThemeMode.DARK, ThemeMode.AMOLED -> true
        ThemeMode.SYSTEM -> isSystemDark()
    }

    private fun isSystemDark(): Boolean =
        (resources.configuration.uiMode and Configuration.UI_MODE_NIGHT_MASK) ==
            Configuration.UI_MODE_NIGHT_YES

    private fun jsThemeName(): String = ViewerSettingsStore.jsThemeName(themeMode, darkTheme)

    private fun color(id: Int): Int = ContextCompat.getColor(this, id)

    private fun currentPalette(): Palette {
        if (themeMode == ThemeMode.AMOLED) {
            val surface = color(R.color.qmdv_amoled_surface)
            return Palette(
                surface = surface,
                surfaceAlt = color(R.color.qmdv_amoled_surface_alt),
                border = color(R.color.qmdv_amoled_border),
                text = color(R.color.qmdv_amoled_text),
                muted = color(R.color.qmdv_amoled_muted),
                accent = color(R.color.qmdv_amoled_accent),
                page = surface,
                isDark = true
            )
        }
        return if (darkTheme) {
            Palette(
                surface = color(R.color.qmdv_dark_surface),
                surfaceAlt = color(R.color.qmdv_dark_surface_alt),
                border = color(R.color.qmdv_dark_border),
                text = color(R.color.qmdv_dark_text),
                muted = color(R.color.qmdv_dark_muted),
                accent = color(R.color.qmdv_dark_accent),
                page = color(R.color.qmdv_dark_surface),
                isDark = true
            )
        } else {
            Palette(
                surface = color(R.color.qmdv_light_surface),
                surfaceAlt = color(R.color.qmdv_light_surface_alt),
                border = color(R.color.qmdv_light_border),
                text = color(R.color.qmdv_light_text),
                muted = color(R.color.qmdv_light_muted),
                accent = color(R.color.qmdv_light_accent),
                page = color(R.color.qmdv_light_surface),
                isDark = false
            )
        }
    }

    private fun sheetContext(): Context {
        val overlay = when (themeMode) {
            ThemeMode.AMOLED -> R.style.ThemeOverlay_Qmdv_Amoled
            ThemeMode.DARK -> R.style.ThemeOverlay_Qmdv_Dark
            ThemeMode.LIGHT -> R.style.ThemeOverlay_Qmdv_Light
            ThemeMode.SYSTEM ->
                if (darkTheme) R.style.ThemeOverlay_Qmdv_Dark else R.style.ThemeOverlay_Qmdv_Light
        }
        return ContextThemeWrapper(this, overlay)
    }

    /**
     * Repaint the already-inflated chrome. Unlike the old implementation this
     * does not rebuild tabs or reload the WebView, so switching to AMOLED in
     * direct sunlight is instant and never flashes a white page.
     */
    private fun applyChromeTheme() {
        if (!::toolbar.isInitialized) {
            return
        }
        val p = currentPalette()
        window.decorView.setBackgroundColor(p.surface)
        mainContent.setBackgroundColor(p.surface)
        appBarLayout.setBackgroundColor(p.surface)
        toolbar.setBackgroundColor(p.surface)
        toolbar.setTitleTextColor(p.text)
        // The XML default follows the OS night mode; keep the overflow popup
        // consistent with the in-app light / dark / AMOLED choice instead.
        toolbar.popupTheme = if (p.isDark) {
            androidx.appcompat.R.style.ThemeOverlay_AppCompat_Dark
        } else {
            androidx.appcompat.R.style.ThemeOverlay_AppCompat_Light
        }
        appBarDivider.setBackgroundColor(p.border)
        bottomChrome.setBackgroundColor(p.surface)
        bottomBar.setBackgroundColor(p.surface)
        searchBar.setBackgroundColor(p.surface)
        searchDivider.setBackgroundColor(p.border)

        val inactiveTint = ColorStateList.valueOf(p.muted)
        for (button in listOf(
            bottomNavButton,
            bottomOpenButton,
            bottomRecentButton,
            bottomSearchButton,
            bottomDisplayButton
        )) {
            button.setTextColor(p.muted)
            TextViewCompat.setCompoundDrawableTintList(button, inactiveTint)
        }
        val tabsColor = if (tabs.size > 1) p.accent else p.muted
        bottomTabsButton.setTextColor(tabsColor)
        TextViewCompat.setCompoundDrawableTintList(
            bottomTabsButton,
            ColorStateList.valueOf(tabsColor)
        )
        updateTabsLabel()

        searchInput.setTextColor(p.text)
        searchInput.setHintTextColor(p.muted)
        searchCount.setTextColor(p.muted)
        val searchTint = ColorStateList.valueOf(p.muted)
        for (button in listOf(searchClear, searchPrev, searchNext, searchClose)) {
            ImageViewCompat.setImageTintList(button, searchTint)
        }

        webView.setBackgroundColor(p.page)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            window.isNavigationBarContrastEnforced = false
        }
        WindowCompat.getInsetsController(window, window.decorView).apply {
            isAppearanceLightStatusBars = !p.isDark
            isAppearanceLightNavigationBars = !p.isDark
        }
        invalidateOptionsMenu()
    }

    /**
     * Switch light / dark / AMOLED in place. The page itself is recoloured via
     * the Rust-provided `window.qmdvApplyTheme` hook; the WebView is not
     * reloaded.
     */
    private fun applyThemeMode(mode: ThemeMode) {
        if (mode == themeMode) {
            return
        }
        themeMode = mode
        darkTheme = isDarkFor(mode)
        ViewerSettingsStore.saveThemeMode(preferences, mode)
        applyChromeTheme()
        applyThemeToPage()
    }

    private fun applyThemeToPage() {
        if (!::webView.isInitialized) {
            return
        }
        webView.setBackgroundColor(pageBackground())
        val theme = JSONObject.quote(jsThemeName())
        // `qmdvApplyTheme` is being added to the Rust page; an older page
        // without it must not throw inside the WebView.
        webView.evaluateJavascript(
            "(function(){try{if(window.qmdvApplyTheme){window.qmdvApplyTheme($theme);}}catch(e){}})()",
            null
        )
        if (displayedTabId != -1L) {
            // The visible page was recoloured in place; a later showTab() of
            // the same tab must not reload just because the theme changed.
            displayedTheme = jsThemeName()
        }
    }

    private fun pageBackground(): Int = currentPalette().page

    private fun setTextZoom(percent: Int) {
        textZoomPercent = ViewerSettingsStore.normalizeTextZoom(percent)
        webView.settings.textZoom = textZoomPercent
        ViewerSettingsStore.saveTextZoom(preferences, textZoomPercent)
    }

    private fun setWordWrap(enabled: Boolean) {
        wordWrap = enabled
        ViewerSettingsStore.saveWordWrap(preferences, enabled)
        applyWordWrap()
    }

    private fun applyWordWrap() {
        if (!::webView.isInitialized) {
            return
        }
        val js = if (wordWrap) "true" else "false"
        webView.evaluateJavascript(
            "(function(){try{if(window.qmdvSetWordWrap){window.qmdvSetWordWrap($js);}}catch(e){}})()",
            null
        )
    }

    private fun setPageWidth(mode: String) {
        val normalized = ViewerSettingsStore.normalizePageWidth(mode)
        pageWidth = normalized
        ViewerSettingsStore.savePageWidth(preferences, normalized)
        applyPageWidth()
    }

    private fun applyPageWidth() {
        if (!::webView.isInitialized) {
            return
        }
        val mode = JSONObject.quote(pageWidth)
        webView.evaluateJavascript(
            "(function(){try{if(window.qmdvSetPageWidth){window.qmdvSetPageWidth($mode);}}catch(e){}})()",
            null
        )
    }

    private fun setHardBreaks(enabled: Boolean) {
        hardBreaks = enabled
        ViewerSettingsStore.saveHardBreaks(preferences, enabled)
        applyHardBreaks()
    }

    private fun applyHardBreaks() {
        if (!::webView.isInitialized) {
            return
        }
        val js = if (hardBreaks) "true" else "false"
        webView.evaluateJavascript(
            "(function(){try{if(window.qmdvSetHardBreaks){window.qmdvSetHardBreaks($js);}}catch(e){}})()",
            null
        )
    }

    private fun setKeepScreenOn(enabled: Boolean) {
        keepScreenOn = enabled
        ViewerSettingsStore.saveKeepScreenOn(preferences, enabled)
        applyKeepScreenOn()
    }

    private fun setChapterBadge(enabled: Boolean) {
        chapterBadge = enabled
        ViewerSettingsStore.saveChapterBadge(preferences, enabled)
        applyChapterBadge()
    }

    /**
     * Show/hide the floating current-chapter badge. The Rust page implements
     * `qmdvSetChapterBadge`; older pages simply ignore the call.
     */
    private fun applyChapterBadge() {
        if (!::webView.isInitialized) {
            return
        }
        val js = if (chapterBadge) "true" else "false"
        webView.evaluateJavascript(
            "(function(){try{if(window.qmdvSetChapterBadge){window.qmdvSetChapterBadge($js);}}catch(e){}})()",
            null
        )
    }

    private fun applyKeepScreenOn() {
        if (keepScreenOn) {
            window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        } else {
            window.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        }
    }

    private fun setHideBarsOnScroll(enabled: Boolean) {
        hideBarsOnScroll = enabled
        ViewerSettingsStore.saveHideBarsOnScroll(preferences, enabled)
        barScrollAccum = 0
        showChrome()
    }

    private fun setShowHiddenFiles(enabled: Boolean) {
        showHiddenFiles = enabled
        ViewerSettingsStore.saveShowHiddenFiles(preferences, enabled)
        // Directory listings are cached unfiltered; rebuild the tree with the
        // new filter so dot-files appear / disappear immediately.
        dirCache.clear()
        if (treeRoot != null) {
            rebuildTreeAsync()
        }
    }

    // ------------------------------------------------------------------
    // Scroll-linked chrome hiding
    // ------------------------------------------------------------------

    private fun handleScrollForChrome(scrollY: Int, oldScrollY: Int) {
        if (!hideBarsOnScroll || searchBar.visibility == View.VISIBLE) {
            return
        }
        // Ignore the scroll events generated by restoring / jumping to a
        // position; otherwise opening the outline would hide the toolbar.
        if (SystemClock.uptimeMillis() < chromeAutoHideSuppressedUntilMs) {
            return
        }
        val dy = scrollY - oldScrollY
        if (scrollY <= 0) {
            barScrollAccum = 0
            showChrome()
            return
        }
        barScrollAccum = (barScrollAccum + dy)
            .coerceIn(-dp(this, 24), dp(this, 24))
        if (dy > 0 && barScrollAccum > dp(this, 8)) {
            hideChrome()
        } else if (dy < 0 && barScrollAccum < -dp(this, 4)) {
            showChrome()
        }
    }

    private fun hideChrome() {
        if (chromeHidden) {
            return
        }
        chromeHidden = true
        // Growing the page height near the bottom clamps scrollY upward, which
        // would otherwise look like a user scroll and immediately show again.
        suppressChromeAutoHide()
        applyContentMargins()
        val appBarHeight = if (appBarLayout.height > 0) {
            appBarLayout.height
        } else {
            dp(this, 57)
        }
        val bottomHeight = if (bottomChrome.height > 0) {
            bottomChrome.height
        } else {
            dp(this, 56)
        }
        appBarLayout.animate()
            .translationY(-appBarHeight.toFloat())
            .setDuration(CHROME_ANIM_MS)
            .setInterpolator(DecelerateInterpolator())
            .start()
        bottomChrome.animate()
            .translationY(bottomHeight.toFloat())
            .setDuration(CHROME_ANIM_MS)
            .setInterpolator(DecelerateInterpolator())
            .start()
    }

    private fun showChrome() {
        if (!chromeHidden) {
            return
        }
        chromeHidden = false
        suppressChromeAutoHide()
        applyContentMargins()
        appBarLayout.animate()
            .translationY(0f)
            .setDuration(CHROME_ANIM_MS)
            .setInterpolator(DecelerateInterpolator())
            .start()
        bottomChrome.animate()
            .translationY(0f)
            .setDuration(CHROME_ANIM_MS)
            .setInterpolator(DecelerateInterpolator())
            .start()
    }

    /**
     * Reconcile the WebView's top/bottom margins with the chrome that is
     * currently laid out. With both bars hidden the page fills the whole
     * window (no blank strips); with them visible the page sits between them.
     */
    private fun applyContentMargins() {
        if (!::webViewContainer.isInitialized ||
            !::appBarLayout.isInitialized ||
            !::bottomChrome.isInitialized
        ) {
            return
        }
        val params = webViewContainer.layoutParams as? ViewGroup.MarginLayoutParams ?: return
        // When the bars are hidden, keep the system/cutout/IME insets; only the
        // bars' own height is reclaimed. Zeroing these would draw content under
        // the status bar and navigation gesture area.
        val top = if (chromeHidden) {
            contentTopInset
        } else {
            appBarLayout.height.coerceAtLeast(0)
        }
        val bottom = if (chromeHidden) {
            contentBottomInset
        } else {
            bottomChrome.height.coerceAtLeast(0)
        }
        if (params.topMargin == top && params.bottomMargin == bottom) {
            return
        }
        params.topMargin = top
        params.bottomMargin = bottom
        webViewContainer.layoutParams = params
    }

    /**
     * Apply the page margins after the current layout pass. Calling
     * [applyContentMargins] synchronously from an `OnLayoutChangeListener`
     * requests a layout while the parent is still inside `onLayout()`, which
     * can be dropped until something else invalidates the hierarchy.
     */
    private fun scheduleContentMargins() {
        if (!::webViewContainer.isInitialized) {
            return
        }
        webViewContainer.post {
            applyContentMargins()
            syncHiddenBarTranslations()
        }
    }

    /**
     * Keep translated-away bars fully off-screen when their measured height
     * changes while hidden (e.g. rotation changes the status/cutout/nav insets).
     */
    private fun syncHiddenBarTranslations() {
        if (!chromeHidden ||
            !::appBarLayout.isInitialized ||
            !::bottomChrome.isInitialized
        ) {
            return
        }
        appBarLayout.translationY = -appBarLayout.height.toFloat()
        bottomChrome.translationY = bottomChrome.height.toFloat()
    }

    private fun suppressChromeAutoHide() {
        chromeAutoHideSuppressedUntilMs =
            SystemClock.uptimeMillis() + CHROME_AUTOHIDE_SUPPRESS_MS
    }

    // ------------------------------------------------------------------
    // Search
    // ------------------------------------------------------------------

    private fun openSearch() {
        if (searchBar.visibility == View.VISIBLE) {
            searchInput.requestFocus()
            showKeyboard(searchInput)
            return
        }
        showChrome()
        barScrollAccum = 0
        bottomBar.visibility = View.GONE
        searchDivider.visibility = View.VISIBLE
        searchBar.visibility = View.VISIBLE
        val tab = tabs.getOrNull(activeIndex)
        pendingSearch = tab?.searchQuery.orEmpty()
        setSearchTextSilently(pendingSearch)
        searchInput.setSelection(searchInput.text.length)
        searchInput.requestFocus()
        showKeyboard(searchInput)
        updateBackCallback()
    }

    private fun closeSearch() {
        searchDebounce?.let { mainHandler.removeCallbacks(it) }
        searchBar.visibility = View.GONE
        searchDivider.visibility = View.GONE
        bottomBar.visibility = View.VISIBLE
        pendingSearch = ""
        searchCount.text = ""
        searchError.text = ""
        searchError.visibility = View.GONE
        tabs.getOrNull(activeIndex)?.searchQuery = ""
        webView.clearMatches()
        webView.evaluateJavascript(
            "(function(){try{if(window.qmdvFindClear){window.qmdvFindClear();}}catch(e){}})()",
            null
        )
        hideKeyboard()
        updateBackCallback()
    }

    private fun setSearchTextSilently(query: String) {
        if (searchInput.text.toString() == query) {
            return
        }
        suppressSearchWatcher = true
        try {
            searchInput.setText(query)
        } finally {
            suppressSearchWatcher = false
        }
    }

    private fun runSearch(query: String) {
        val tab = tabs.getOrNull(activeIndex) ?: return
        tab.searchQuery = query
        if (query.isEmpty()) {
            webView.clearMatches()
            webView.evaluateJavascript(
                "(function(){try{if(window.qmdvFindClear){window.qmdvFindClear();}}catch(e){}})()",
                null
            )
            searchCount.text = ""
            searchError.text = ""
            searchError.visibility = View.GONE
            return
        }
        suppressChromeAutoHide()
        val quoted = JSONObject.quote(query)
        val opts = "{\"caseSensitive\":$searchCaseSensitive," +
            "\"wholeWord\":$searchWholeWord,\"regex\":$searchRegex}"
        webView.evaluateJavascript(
            "(function(){try{if(typeof window.qmdvFind==='function'){" +
                "return window.qmdvFind($quoted,$opts);}}catch(e){" +
                "return {count:0,active:-1,error:String(e)};}return null;})()"
        ) { raw ->
            if (isFinishing || isDestroyed) {
                return@evaluateJavascript
            }
            if (pendingSearch != query) {
                return@evaluateJavascript
            }
            val parsed = parseSearchResultJson(raw)
            if (parsed == null) {
                searchError.text = ""
                searchError.visibility = View.GONE
                webView.findAllAsync(query)
            } else if (parsed.error != null) {
                searchCount.text = getString(R.string.search_regex_error)
                searchError.text = parsed.error
                searchError.visibility = View.VISIBLE
            } else {
                searchError.text = ""
                searchError.visibility = View.GONE
                searchCount.text = formatSearchResultCount(parsed.count, parsed.active)
            }
        }
    }

    private fun stepSearch(forward: Boolean) {
        val fn = if (forward) "qmdvFindNext" else "qmdvFindPrev"
        webView.evaluateJavascript(
            "(function(){try{if(typeof window.$fn==='function'){" +
                "return window.$fn();}}catch(e){}return null;})()"
        ) { raw ->
            if (isFinishing || isDestroyed) {
                return@evaluateJavascript
            }
            val parsed = parseSearchResultJson(raw)
            if (parsed == null) {
                webView.findNext(forward)
            } else if (parsed.error == null) {
                searchError.text = ""
                searchError.visibility = View.GONE
                searchCount.text = formatSearchResultCount(parsed.count, parsed.active)
            }
        }
    }

    private fun showKeyboard(view: View) {
        val imm = getSystemService(Context.INPUT_METHOD_SERVICE) as? InputMethodManager ?: return
        imm.showSoftInput(view, InputMethodManager.SHOW_IMPLICIT)
    }

    private fun hideKeyboard() {
        val imm = getSystemService(Context.INPUT_METHOD_SERVICE) as? InputMethodManager ?: return
        imm.hideSoftInputFromWindow(webView.windowToken, 0)
    }

    // ------------------------------------------------------------------
    // Bottom sheets
    // ------------------------------------------------------------------

    private fun showNavigationSheet(initialMode: DrawerMode = navMode) {
        if (isFinishing || isDestroyed || navSheet?.isShowing == true) {
            return
        }
        showChrome()
        val context = sheetContext()
        val dialog = BottomSheetDialog(context)
        val view = LayoutInflater.from(context).inflate(R.layout.sheet_navigation, null)
        dialog.setContentView(view)

        val outlineAdapter = bindNavigationLists(context, view, dialog)
        navSheet = dialog
        bindNavigationFilterAndButtons(view, dialog)

        dialog.setOnDismissListener {
            if (navSheet === dialog) {
                navSheet = null
                navTreeAdapter = null
                navOutlineAdapter = null
                navRecentAdapter = null
            }
        }

        navMode = initialMode
        setNavMode(initialMode)
        dialog.show()
        if (initialMode == DrawerMode.OUTLINE) {
            syncOutlineScrollSpy(outlineAdapter)
        }
    }

    private fun bindNavigationLists(
        context: Context,
        view: View,
        dialog: BottomSheetDialog
    ): OutlineAdapter {
        val treeList = view.findViewById<RecyclerView>(R.id.navTreeList)
        val outlineList = view.findViewById<RecyclerView>(R.id.navOutlineList)
        val recentList = view.findViewById<RecyclerView>(R.id.navRecentList)
        treeList.layoutManager = LinearLayoutManager(context)
        outlineList.layoutManager = LinearLayoutManager(context)
        recentList.layoutManager = LinearLayoutManager(context)

        val treeAdapter = TreeAdapter { row ->
            if (row.isDirectory) {
                toggleTree(row.key)
            } else {
                dialog.dismiss()
                openUri(row.uri)
            }
        }
        val outlineAdapter = OutlineAdapter { item ->
            scrollToOutline(item)
            dialog.dismiss()
        }
        val recentAdapter = RecentAdapter { entry ->
            dialog.dismiss()
            if (entry.isFolder) {
                setTreeRoot(entry.uri)
            } else {
                openUri(entry.uri)
            }
        }
        treeList.adapter = treeAdapter
        outlineList.adapter = outlineAdapter
        recentList.adapter = recentAdapter
        navTreeAdapter = treeAdapter
        navOutlineAdapter = outlineAdapter
        navRecentAdapter = recentAdapter
        return outlineAdapter
    }

    private fun bindNavigationFilterAndButtons(view: View, dialog: BottomSheetDialog) {
        // The filter is per-sheet; reopening starts unfiltered so the tree is
        // never mysteriously empty because of an old query.
        navFilterQuery = ""
        val filterInput = view.findViewById<EditText>(R.id.navFilterInput)
        val filterClear = view.findViewById<ImageButton>(R.id.navFilterClear)
        filterClear.visibility = View.GONE
        filterInput.addTextChangedListener(object : TextWatcher {
            override fun beforeTextChanged(s: CharSequence?, start: Int, count: Int, after: Int) = Unit
            override fun onTextChanged(s: CharSequence?, start: Int, before: Int, count: Int) = Unit
            override fun afterTextChanged(s: Editable?) {
                applyNavFilter(s?.toString().orEmpty())
            }
        })
        filterClear.setOnClickListener { filterInput.setText("") }

        view.findViewById<View>(R.id.navOutlineButton).setOnClickListener {
            setNavMode(DrawerMode.OUTLINE)
        }
        view.findViewById<View>(R.id.navTreeButton).setOnClickListener {
            setNavMode(DrawerMode.TREE)
        }
        view.findViewById<View>(R.id.navRecentButton).setOnClickListener {
            setNavMode(DrawerMode.RECENT)
        }
        view.findViewById<MaterialButton>(R.id.navOpenFolder).setOnClickListener {
            dialog.dismiss()
            openTreeLauncher.launch(null)
        }
        view.findViewById<MaterialButton>(R.id.navRefresh).setOnClickListener {
            // Manual refresh is the only way to see external changes; the
            // cached listings otherwise survive expand / collapse.
            dirCache.clear()
            rebuildTreeAsync()
        }
    }

    /** Apply the local outline / tree filter and refresh the hint line. */
    private fun applyNavFilter(query: String) {
        navFilterQuery = query
        navTreeAdapter?.setFilter(query)
        navOutlineAdapter?.setFilter(query)
        navSheet?.findViewById<ImageButton>(R.id.navFilterClear)?.visibility =
            if (query.isEmpty()) View.GONE else View.VISIBLE
        updateNavHint()
    }

    /**
     * Context-sensitive empty-state / hint text. A non-empty filter that hides
     * everything reports "一致なし" instead of the normal empty-state message.
     */
    private fun updateNavHint() {
        val hint = navSheet?.findViewById<TextView>(R.id.navHint) ?: return
        hint.text = when (navMode) {
            DrawerMode.OUTLINE -> {
                val total = tabs.getOrNull(activeIndex)?.toc.orEmpty()
                when {
                    total.isEmpty() -> getString(R.string.outline_empty)
                    navOutlineAdapter?.itemCount == 0 -> getString(R.string.nav_no_match)
                    else -> getString(R.string.outline_hint)
                }
            }
            DrawerMode.TREE -> when {
                treeRoot == null -> getString(R.string.tree_no_folder)
                navTreeAdapter?.itemCount == 0 && navFilterQuery.isNotEmpty() ->
                    getString(R.string.nav_no_match)
                else -> getString(R.string.tree_hint)
            }
            DrawerMode.RECENT -> if (recentEntries.isEmpty()) {
                getString(R.string.recent_empty)
            } else {
                getString(R.string.recent_hint)
            }
        }
    }

    private fun setNavMode(mode: DrawerMode) {
        navMode = mode
        val dialog = navSheet ?: return
        val p = currentPalette()
        val accent = p.accent
        val muted = p.muted
        val segments = listOf(
            requireNotNull(dialog.findViewById<TextView>(R.id.navOutlineButton)) to
                DrawerMode.OUTLINE,
            requireNotNull(dialog.findViewById<TextView>(R.id.navTreeButton)) to
                DrawerMode.TREE,
            requireNotNull(dialog.findViewById<TextView>(R.id.navRecentButton)) to
                DrawerMode.RECENT
        )
        for ((button, segment) in segments) {
            styleSegmentButton(button, segment == mode, accent, muted)
        }
        requireNotNull(dialog.findViewById<RecyclerView>(R.id.navOutlineList)).visibility =
            if (mode == DrawerMode.OUTLINE) View.VISIBLE else View.GONE
        requireNotNull(dialog.findViewById<RecyclerView>(R.id.navTreeList)).visibility =
            if (mode == DrawerMode.TREE) View.VISIBLE else View.GONE
        requireNotNull(dialog.findViewById<RecyclerView>(R.id.navRecentList)).visibility =
            if (mode == DrawerMode.RECENT) View.VISIBLE else View.GONE

        when (mode) {
            DrawerMode.OUTLINE -> {
                updateOutline()
                if (dialog.isShowing) {
                    navOutlineAdapter?.let { syncOutlineScrollSpy(it) }
                }
            }
            DrawerMode.TREE -> {
                rebuildTreeAsync()
            }
            DrawerMode.RECENT -> updateRecent()
        }
        updateNavHint()
    }

    /** Segmented-control styling: accent text + pill when active, muted when not. */
    private fun styleSegmentButton(
        button: TextView,
        active: Boolean,
        activeColor: Int,
        inactiveColor: Int
    ) {
        val target = if (active) activeColor else inactiveColor
        button.setTextColor(target)
        if (active) {
            button.setBackgroundResource(R.drawable.bg_segment_active_m3)
        } else {
            button.setBackgroundColor(Color.TRANSPARENT)
        }
    }

    private fun updateOutline() {
        val tab = tabs.getOrNull(activeIndex)
        val toc = tab?.toc.orEmpty()
        navOutlineAdapter?.submit(toc)
        if (navMode == DrawerMode.OUTLINE) {
            updateNavHint()
        }
    }

    /**
     * Scroll spy: ask the page which heading sits at the viewport edge once
     * (when the outline sheet opens or the outline segment is selected), then
     * highlight and reveal that row. Deliberately not polled on scroll.
     */
    private fun syncOutlineScrollSpy(adapter: OutlineAdapter) {
        webView.evaluateJavascript(
            "(function(){try{return window.qmdvCurrentHeading?window.qmdvCurrentHeading():null}" +
                "catch(e){return null}})()"
        ) { raw ->
            if (isFinishing || isDestroyed) {
                return@evaluateJavascript
            }
            if (navOutlineAdapter !== adapter || navSheet?.isShowing != true) {
                return@evaluateJavascript
            }
            val index = adapter.setActiveSlug(parseJsString(raw))
            if (index >= 0) {
                navSheet?.findViewById<RecyclerView>(R.id.navOutlineList)
                    ?.scrollToPosition(index)
            }
        }
    }

    /** `evaluateJavascript` returns JSON: `"slug"`, `""` or `null`. */
    private fun parseJsString(raw: String?): String? {
        if (raw.isNullOrEmpty() || raw == "null") {
            return null
        }
        return runCatching { JSONTokener(raw).nextValue() as? String }
            .getOrNull()
            ?.takeIf { it.isNotEmpty() }
    }

    private fun scrollToOutline(item: TocItem) {
        val slug = JSONObject.quote(item.slug)
        suppressChromeAutoHide()
        webView.evaluateJavascript(
            "(function(){try{return !!(window.qmdvScrollToAnchor && window.qmdvScrollToAnchor($slug));}catch(e){return false;}})()",
            null
        )
    }

    private fun showDisplaySettingsSheet() {
        if (isFinishing || isDestroyed) {
            return
        }
        // Guard duplicate opens (a theme switch dismisses and reopens it).
        if (displaySheet?.isShowing == true) {
            return
        }
        showChrome()
        val context = sheetContext()
        val dialog = BottomSheetDialog(context)
        val view = LayoutInflater.from(context).inflate(R.layout.sheet_display_settings, null)
        dialog.setContentView(view)

        bindDisplayZoomControls(view)
        bindDisplayThemeControls(view, dialog)
        bindDisplayPageWidthControls(view)
        bindDisplayTabWidthControls(view)
        bindDisplayToggleControls(view)

        view.findViewById<View>(R.id.displayClearCache).setOnClickListener {
            clearCaches()
        }

        displaySheet = dialog
        dialog.setOnDismissListener {
            if (displaySheet === dialog) {
                displaySheet = null
            }
        }
        dialog.show()
    }

    private fun bindDisplayZoomControls(view: View) {
        val slider = view.findViewById<Slider>(R.id.displayZoomSlider)
        val valueLabel = view.findViewById<TextView>(R.id.displayZoomValue)
        val initialZoom = (ViewerSettingsStore.normalizeTextZoom(textZoomPercent) / 10 * 10)
        if (initialZoom != textZoomPercent) {
            setTextZoom(initialZoom)
        }
        valueLabel.text = "$initialZoom%"
        slider.value = initialZoom.toFloat()
        slider.addOnChangeListener { _, value, fromUser ->
            val percent = ViewerSettingsStore.normalizeTextZoom(value.toInt())
            valueLabel.text = "$percent%"
            if (fromUser) {
                setTextZoom(percent)
            }
        }
        view.findViewById<MaterialButton>(R.id.displayZoomReset).setOnClickListener {
            setTextZoom(ViewerSettingsStore.DEFAULT_TEXT_ZOOM)
            slider.value = ViewerSettingsStore.DEFAULT_TEXT_ZOOM.toFloat()
            valueLabel.text = "${ViewerSettingsStore.DEFAULT_TEXT_ZOOM}%"
        }
    }

    private fun bindDisplayThemeControls(view: View, dialog: BottomSheetDialog) {
        val themeGroup = view.findViewById<RadioGroup>(R.id.displayThemeGroup)
        val checked = when (themeMode) {
            ThemeMode.SYSTEM -> R.id.displayThemeSystem
            ThemeMode.LIGHT -> R.id.displayThemeLight
            ThemeMode.DARK -> R.id.displayThemeDark
            ThemeMode.AMOLED -> R.id.displayThemeAmoled
        }
        themeGroup.check(checked)
        themeGroup.setOnCheckedChangeListener { _, id ->
            val mode = when (id) {
                R.id.displayThemeLight -> ThemeMode.LIGHT
                R.id.displayThemeDark -> ThemeMode.DARK
                R.id.displayThemeAmoled -> ThemeMode.AMOLED
                else -> ThemeMode.SYSTEM
            }
            applyThemeMode(mode)
            // Re-inflate the sheet so its Material overlay matches the new
            // palette, without touching the document WebView.
            dialog.dismiss()
            // Let the old window finish dismissing before presenting the
            // re-themed sheet.
            mainHandler.post { showDisplaySettingsSheet() }
        }
    }

    private fun bindDisplayPageWidthControls(view: View) {
        val pageWidthGroup = view.findViewById<MaterialButtonToggleGroup>(
            R.id.displayPageWidthGroup
        )
        val checkedWidth = when (pageWidth) {
            ViewerSettingsStore.PAGE_WIDTH_AUTO -> R.id.displayPageWidthAuto
            ViewerSettingsStore.PAGE_WIDTH_READABLE -> R.id.displayPageWidthReadable
            else -> R.id.displayPageWidthFixed
        }
        pageWidthGroup.check(checkedWidth)
        pageWidthGroup.addOnButtonCheckedListener { _, checkedId, isChecked ->
            if (!isChecked) {
                return@addOnButtonCheckedListener
            }
            val mode = when (checkedId) {
                R.id.displayPageWidthAuto -> ViewerSettingsStore.PAGE_WIDTH_AUTO
                R.id.displayPageWidthReadable -> ViewerSettingsStore.PAGE_WIDTH_READABLE
                else -> ViewerSettingsStore.PAGE_WIDTH_FIXED
            }
            setPageWidth(mode)
        }
    }

    private fun bindDisplayTabWidthControls(view: View) {
        val tabWidthGroup = view.findViewById<MaterialButtonToggleGroup>(
            R.id.displayTabWidthGroup
        )
        val checkedTabWidth = when (tabWidth) {
            2 -> R.id.displayTabWidth2
            8 -> R.id.displayTabWidth8
            else -> R.id.displayTabWidth4
        }
        tabWidthGroup.check(checkedTabWidth)
        tabWidthGroup.addOnButtonCheckedListener { _, checkedId, isChecked ->
            if (!isChecked) {
                return@addOnButtonCheckedListener
            }
            val width = when (checkedId) {
                R.id.displayTabWidth2 -> 2
                R.id.displayTabWidth8 -> 8
                else -> 4
            }
            setTabWidth(width)
        }
    }

    private fun bindDisplayToggleControls(view: View) {
        fun bindSwitch(id: Int, initial: Boolean, onChange: (Boolean) -> Unit) {
            val switch = view.findViewById<SwitchMaterial>(id)
            switch.isChecked = initial
            switch.setOnCheckedChangeListener { _, checkedNow -> onChange(checkedNow) }
        }
        bindSwitch(R.id.displayHardBreaks, hardBreaks, ::setHardBreaks)
        bindSwitch(R.id.displayWordWrap, wordWrap, ::setWordWrap)
        bindSwitch(R.id.displayKeepScreenOn, keepScreenOn, ::setKeepScreenOn)
        bindSwitch(R.id.displayChapterBadge, chapterBadge, ::setChapterBadge)
        bindSwitch(R.id.displayHideBars, hideBarsOnScroll, ::setHideBarsOnScroll)
        bindSwitch(R.id.displayShowHiddenFiles, showHiddenFiles, ::setShowHiddenFiles)
        bindSwitch(R.id.displayLoadRemoteImages, loadRemoteImages, ::setLoadRemoteImages)
    }

    /**
     * Invalidate cached HTML and media token references for all open tabs (and
     * any pending-close tab) and restart rendering of the active tab.
     */
    private fun invalidateRenderedTabs(
        resetSourceBytes: Boolean,
        clearLocalMedia: Boolean = false,
        clearRemoteMedia: Boolean = false
    ) {
        cacheGeneration++
        tabs.forEach { it.renderToken++ }
        if (clearLocalMedia) {
            localMediaStore.clear()
        }
        if (clearRemoteMedia) {
            remoteMediaStore.clear()
            remoteImageLoader.clearCache()
        }
        val resetTab: (DocTab) -> Unit = {
            it.html = null
            it.localMediaTokens = emptySet()
            it.remoteMediaTokens = emptySet()
            if (resetSourceBytes) {
                it.sourceUtf8Bytes = null
            }
        }
        tabs.forEach(resetTab)
        pendingClose?.tab?.let(resetTab)
        syncPinnedLocalMedia()
        displayedTabId = -1L
        displayedHtml = null
        displayedPlaceholder = false
    }

    /**
     * Drop the WebView HTTP/cache + rendered page caches, the recent-access
     * history, and show a fresh page. Settings and open tabs are kept.
     */
    private fun clearCaches() {
        webView.clearCache(true)
        webView.clearHistory()
        WebStorage.getInstance().deleteAllData()
        crashGuard.clear()
        dirCache.clear()
        invalidateRenderedTabs(
            resetSourceBytes = false,
            clearLocalMedia = true,
            clearRemoteMedia = true
        )
        // The clear action also resets the user-visible recent history.
        recentEntries = emptyList()
        updateRecent()
        writeSessionAsync()
        tabs.getOrNull(activeIndex)?.let { renderTab(it) }
        Toast.makeText(this, getString(R.string.cache_cleared), Toast.LENGTH_SHORT).show()
    }

    /**
     * Persist the remote-image toggle and rebuild rendered Markdown pages so
     * enabling/disabling it takes effect immediately. Cached HTML embeds the
     * proxy URLs (or not), so every tab's cached page and remote tokens are
     * invalidated and the active tab is re-rendered.
     */
    private fun setLoadRemoteImages(enabled: Boolean) {
        if (loadRemoteImages == enabled) {
            return
        }
        loadRemoteImages = enabled
        ViewerSettingsStore.saveLoadRemoteImages(preferences, enabled)
        if (!::webView.isInitialized) {
            return
        }
        invalidateRenderedTabs(resetSourceBytes = true, clearRemoteMedia = true)
        tabs.getOrNull(activeIndex)?.let { renderTab(it) }
    }

    /**
     * Persist the code tab width (`2` / `4` / `8`) and re-render tabs so both
     * standalone code files and Markdown fenced code blocks update immediately.
     */
    private fun setTabWidth(width: Int) {
        val sanitized = ViewerSettingsStore.sanitizePresetTabWidth(width)
        if (tabWidth == sanitized) {
            return
        }
        tabWidth = sanitized
        ViewerSettingsStore.saveTabWidth(preferences, sanitized)
        if (!::webView.isInitialized) {
            return
        }
        invalidateRenderedTabs(resetSourceBytes = true)
        tabs.getOrNull(activeIndex)?.let { renderTab(it) }
    }

    private fun showTabsSheet() {
        if (isFinishing || isDestroyed) {
            return
        }
        if (tabsSheet?.isShowing == true) {
            return
        }
        showChrome()
        val context = sheetContext()
        val dialog = BottomSheetDialog(context)
        val view = LayoutInflater.from(context).inflate(R.layout.sheet_tabs, null)
        dialog.setContentView(view)

        val recycler = view.findViewById<RecyclerView>(R.id.tabsList)
        recycler.layoutManager = LinearLayoutManager(context)
        val adapter = TabsAdapter(
            onSelect = { index ->
                selectTab(index)
                dialog.dismiss()
            },
            onClose = { index -> closeTab(index, allowUndo = true) },
            onLongClick = { anchor, index -> showTabRowMenu(anchor, index) }
        )
        recycler.adapter = adapter

        tabsSheet = dialog
        tabsAdapter = adapter
        view.findViewById<MaterialButton>(R.id.tabsOpenFile).setOnClickListener {
            dialog.dismiss()
            openDocumentLauncher.launch(arrayOf("*/*", "image/*"))
        }
        view.findViewById<MaterialButton>(R.id.tabsCloseOthers).setOnClickListener {
            closeOtherTabs()
        }
        dialog.setOnDismissListener {
            if (tabsSheet === dialog) {
                tabsSheet = null
                tabsAdapter = null
            }
        }

        refreshTabsSheet()
        dialog.show()
    }

    private fun refreshTabsSheet() {
        tabsAdapter?.submit(tabs.toList(), activeIndex)
        tabsSheet?.findViewById<TextView>(R.id.tabsSheetTitle)?.text =
            getString(R.string.sheet_tabs_count, tabs.size)
    }

    // ------------------------------------------------------------------
    // SAF folder tree + recent files
    // ------------------------------------------------------------------

    private fun setTreeRoot(uri: Uri) {
        SafDocumentHelper.persistRead(contentResolver, uri)
        dirCache.clear()
        // Keep the raw `tree/…` URI (what SAF persists) separate from the
        // `DocumentFile` (whose `.uri` is a `tree/…/document/…` URI).
        treeRootUri = uri
        treeRoot = DocumentFile.fromTreeUri(this, uri)
        treeGeneration++
        expandedTreeKeys.clear()
        recordRecent(
            uri,
            SafDocumentHelper.displayName(contentResolver, uri) ?: getString(R.string.recent_folder),
            isFolder = true
        )
        navMode = DrawerMode.TREE
        if (navSheet?.isShowing == true) {
            setNavMode(DrawerMode.TREE)
        } else {
            showNavigationSheet(DrawerMode.TREE)
        }
        scheduleSessionSave()
    }

    private fun toggleTree(key: String) {
        if (!expandedTreeKeys.remove(key)) {
            expandedTreeKeys.add(key)
        }
        rebuildTreeAsync()
        scheduleSessionSave()
    }

    /**
     * Drop the tree when its persisted SAF grant has been revoked, and prune
     * "最近" entries whose folder/document grant is gone (the recent list is
     * shown without any other access check).
     */
    private fun verifyTreeAccess() {
        val allowed = SafDocumentHelper.persistedReadUris(contentResolver)
        val keptRecent = recentEntries.filter { SessionStore.isGrantedUri(it.uri, allowed) }
        if (keptRecent.size != recentEntries.size) {
            recentEntries = keptRecent
            updateRecent()
            scheduleSessionSave()
        }
        val root = treeRoot ?: return
        // SAF persists the tree URI, never the DocumentFile's document URI.
        val treeUri = treeRootUri ?: root.uri
        if (SessionStore.isGrantedUri(treeUri.toString(), allowed)) {
            return
        }
        treeRoot = null
        treeRootUri = null
        treeGeneration++
        expandedTreeKeys.clear()
        dirCache.clear()
        navTreeAdapter?.submit(emptyList())
        if (navMode == DrawerMode.TREE) {
            navSheet?.findViewById<TextView>(R.id.navHint)?.text =
                getString(R.string.tree_access_lost)
        }
        scheduleSessionSave()
    }

    private fun rebuildTreeAsync() {
        val root = treeRoot
        val adapter = navTreeAdapter ?: return
        if (root == null) {
            treeGeneration++
            adapter.submit(emptyList())
            return
        }
        // A newer toggle / folder change invalidates this scan. Without the
        // token an older (slower) scan could finish last and replace the rows
        // the user is currently looking at.
        val generation = ++treeGeneration
        val expanded = expandedTreeKeys.toSet()
        ioExecutor.execute {
            val rows = ArrayList<TreeRow>()
            try {
                SafDocumentHelper.collectTreeRows(
                    context = this,
                    dir = root,
                    depth = 0,
                    expanded = expanded,
                    showHiddenFiles = showHiddenFiles,
                    dirCache = dirCache,
                    out = rows
                )
            } catch (_: Throwable) {
                // A revoked SAF permission or an unreadable folder simply ends
                // the tree at the last level that could be listed.
            }
            // Touching the root last keeps the directory the tree is rooted at
            // from being the LRU victim after walking >200 expanded folders.
            SafDocumentHelper.cachedEntries(root, dirCache)
            runOnUiThread {
                if (isFinishing || isDestroyed) {
                    return@runOnUiThread
                }
                if (generation != treeGeneration) {
                    return@runOnUiThread
                }
                if (navTreeAdapter === adapter) {
                    adapter.submit(rows)
                    if (navMode == DrawerMode.TREE) {
                        updateNavHint()
                    }
                }
            }
        }
    }

    private fun updateRecent() {
        val rows = recentEntries.map { entry ->
            RecentEntry(
                name = entry.name,
                uri = Uri.parse(entry.uri),
                isFolder = entry.isFolder,
                parentDir = SessionStore.parentDirLabel(entry),
                openedAtMs = entry.openedAtMs,
                parentKey = SessionStore.parentDirKey(entry)
            )
        }
        navRecentAdapter?.submit(rows)
        if (navMode == DrawerMode.RECENT) {
            updateNavHint()
        }
    }

    private fun recordRecent(
        uri: Uri,
        name: String,
        isFolder: Boolean = false,
        parentDir: String = ""
    ) {
        if (uri.scheme?.lowercase(Locale.ROOT) != "content") {
            return
        }
        val resolvedParent = parentDir.trim().ifBlank {
            SessionStore.deriveParentDirLabel(uri.toString())
        }
        recentEntries = SessionStore.addRecent(
            recentEntries,
            SavedRecent(
                uri = uri.toString(),
                name = name,
                isFolder = isFolder,
                openedAtMs = System.currentTimeMillis(),
                parentDir = resolvedParent,
                parentKey = SessionStore.deriveParentKey(uri.toString())
            )
        )
        if (navMode == DrawerMode.RECENT) {
            updateRecent()
        }
        scheduleSessionSave()
    }

    // ------------------------------------------------------------------
    // Session persistence
    // ------------------------------------------------------------------

    private fun sessionFile(): File = File(filesDir, SessionStore.FILE_NAME)

    /**
     * Reopen the previous tabs / tree / recent list. Only URIs whose persisted
     * SAF read grant is still held are considered, and a tab whose document no
     * longer exists is skipped silently. Returns whether any tab was restored.
     */
    private fun restoreSession(): Boolean {
        // 二重復元しない（既にタブがある場合は呼び出し元の状態を尊重する）。
        if (tabs.isNotEmpty()) {
            return false
        }
        val file = sessionFile()
        if (!file.isFile) {
            return false
        }
        val allowed = SafDocumentHelper.persistedReadUris(contentResolver)
        // A file opened inside a SAF folder inherits the folder's persisted
        // tree grant, so exact-match-only filtering dropped it on restart.
        val state = SessionStore.load(file) {
            SessionStore.isGrantedUri(it, allowed)
        } ?: return false

        recentEntries = state.recent
        state.treeRootUri?.let { text ->
            val raw = runCatching { Uri.parse(text) }.getOrNull() ?: return@let
            // SAF persists the raw tree URI; restore the DocumentFile from it.
            val uri = SessionStore.treeUriOf(raw) ?: return@let
            val doc = runCatching { DocumentFile.fromTreeUri(this, uri) }.getOrNull()
            if (doc != null && runCatching { doc.exists() }.getOrDefault(false)) {
                treeRootUri = uri
                treeRoot = doc
                treeGeneration++
                expandedTreeKeys.clear()
                expandedTreeKeys.addAll(state.expandedTreeKeys)
            }
        }

        val activeUri = state.tabs.getOrNull(state.activeIndex)?.uri
        val restored = ArrayList<DocTab>(state.tabs.size)
        for (saved in state.tabs) {
            // Do not touch SAF here: `DocumentFile.exists()` is a Binder call,
            // and up to MAX_TABS of them on the UI thread made cold start janky.
            // The whole list is restored from the saved grants immediately;
            // missing documents are pruned on `ioExecutor` below.
            restored.add(
                DocTab(
                    id = nextTabId++,
                    uri = Uri.parse(saved.uri),
                    assetName = null,
                    name = saved.name,
                    html = null,
                    toc = emptyList(),
                    scrollY = saved.scrollY,
                    searchQuery = "",
                    renderToken = 0,
                    renderedDark = darkTheme
                )
            )
        }
        tabs.clear()
        tabs.addAll(restored)
        activeIndex = restored.indexOfFirst { it.uri.toString() == activeUri }
            .coerceAtLeast(0)
        if (restored.isNotEmpty()) {
            pruneMissingRestoredTabsAsync()
        }
        return restored.isNotEmpty()
    }

    /**
     * Remove restored tabs whose SAF document was deleted since the session was
     * saved. Runs off the UI thread and re-selects a neighbour when the active
     * tab disappeared.
     */
    private fun pruneMissingRestoredTabsAsync() {
        val snapshot = tabs.map { it.id to it.uri?.toString() }
        if (snapshot.isEmpty()) {
            return
        }
        ioExecutor.execute {
            val missing = snapshot.mapNotNull { (_, uriText) ->
                uriText?.takeIf { !SafDocumentHelper.uriExists(this, it) }
            }.toHashSet()
            if (missing.isEmpty()) {
                return@execute
            }
            runOnUiThread {
                if (isFinishing || isDestroyed) {
                    return@runOnUiThread
                }
                val active = tabs.getOrNull(activeIndex)
                val activeMissing = active?.uri?.toString()?.let { it in missing } == true
                tabs.removeAll { it.uri?.toString()?.let { uri -> uri in missing } == true }
                syncPinnedLocalMedia()
                when {
                    tabs.isEmpty() -> {
                        activeIndex = -1
                        ensureWelcomeTab()
                    }
                    activeMissing -> {
                        activeIndex = activeIndex.coerceIn(0, tabs.lastIndex)
                        showTab(tabs[activeIndex])
                    }
                    else -> {
                        activeIndex = tabs.indexOfFirst { it.id == active?.id }
                            .coerceAtLeast(0)
                    }
                }
                refreshUi()
                scheduleSessionSave()
            }
        }
    }

    private fun snapshotSession(): SessionState {
        val savedTabs = ArrayList<SavedTab>(tabs.size)
        for (tab in tabs) {
            val uri = tab.uri ?: continue
            savedTabs.add(
                SavedTab(
                    uri = uri.toString(),
                    name = tab.name,
                    scrollY = tab.scrollY.coerceAtLeast(0)
                )
            )
        }
        val activeTab = tabs.getOrNull(activeIndex)
        val savedActive = if (activeTab?.uri == null) {
            0
        } else {
            savedTabs.indexOfFirst { it.uri == activeTab.uri.toString() }.coerceAtLeast(0)
        }
        return SessionState(
            tabs = savedTabs,
            activeIndex = savedActive,
            treeRootUri = (treeRootUri ?: treeRoot?.uri)?.toString(),
            expandedTreeKeys = expandedTreeKeys.toList(),
            recent = recentEntries
        )
    }

    /**
     * Debounce background writes triggered by tab / tree changes, then
     * single-flight them on [sessionExecutor]: while one write is running,
     * newer snapshots replace `pendingSessionState` instead of queueing an
     * unbounded number of JSON encodes / file writes. The final state always
     * wins and `SessionStore.save` keeps the atomic tmp → rename.
     */
    private fun scheduleSessionSave() {
        sessionSave?.let { mainHandler.removeCallbacks(it) }
        val runnable = Runnable { writeSessionAsync() }
        sessionSave = runnable
        mainHandler.postDelayed(runnable, SESSION_SAVE_DEBOUNCE_MS)
    }

    /** Write immediately (used by `onPause`, where the process may be killed). */
    private fun flushSessionSave() {
        sessionSave?.let { mainHandler.removeCallbacks(it) }
        sessionSave = null
        writeSessionAsync()
    }

    private fun writeSessionAsync() {
        val state = snapshotSession()
        val startWorker = synchronized(sessionWriteLock) {
            pendingSessionState = state
            if (sessionWriteInFlight) {
                false
            } else {
                sessionWriteInFlight = true
                true
            }
        }
        if (!startWorker) {
            return
        }
        val started = runCatching {
            sessionExecutor.execute { drainSessionWrites() }
        }
        if (started.isFailure) {
            // Executor already shut down: clear the flag so a later write can
            // retry instead of being silently considered "in flight".
            synchronized(sessionWriteLock) {
                sessionWriteInFlight = false
            }
        }
    }

    /** Encode/write the newest pending snapshot until none is left. */
    private fun drainSessionWrites() {
        val file = sessionFile()
        while (true) {
            val state = synchronized(sessionWriteLock) {
                val next = pendingSessionState
                pendingSessionState = null
                if (next == null) {
                    sessionWriteInFlight = false
                }
                next
            } ?: return
            runCatching { SessionStore.save(file, state) }
        }
    }

    private fun hasPersistedRead(uri: Uri): Boolean =
        SafDocumentHelper.hasPersistedRead(contentResolver, uri)

    private fun isMarkdownName(name: String): Boolean =
        SafDocumentHelper.isMarkdownName(name)

    // Intents / files
    // ------------------------------------------------------------------

    private fun handleIntent(intent: Intent?) {
        if (intent == null) {
            return
        }
        if (intent.action == Intent.ACTION_VIEW) {
            val uri = intent.data ?: return
            if (uri.scheme?.lowercase(Locale.ROOT) != "content") {
                // `file://` and other schemes are never read (see `openUri`).
                Toast.makeText(this, "content:// のファイルのみ開けます", Toast.LENGTH_LONG).show()
                return
            }
            SafDocumentHelper.persistRead(contentResolver, uri)
            openUri(uri)
        }
    }

    // ------------------------------------------------------------------
    // Static HTML helpers (loading / error / fallback pages)
    // ------------------------------------------------------------------

    private fun messagePage(title: String, body: String, theme: String): String {
        return "<!DOCTYPE html><html data-theme=\"$theme\">" +
            "<head><meta charset=\"utf-8\">" +
            "<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">" +
            "<style>${pageStyleVars()}" +
            "body{margin:0;padding:24px;background:var(--bg);color:var(--fg);" +
            "font-family:-apple-system,Roboto,\"Noto Sans JP\",sans-serif;line-height:1.6}" +
            "h1{font-size:1.2em;margin:0 0 12px}p{color:var(--muted);margin:0}</style></head>" +
            "<body><h1>${escapeHtml(title)}</h1><p>${escapeHtml(body)}</p>" +
            "${themeScript()}</body></html>"
    }

    private fun placeholderHtml(label: String, name: String, theme: String): String {
        return "<!DOCTYPE html><html data-theme=\"$theme\">" +
            "<head><meta charset=\"utf-8\">" +
            "<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">" +
            "<style>${pageStyleVars()}" +
            "body{margin:0;padding:32px;background:var(--bg);color:var(--muted);" +
            "font-family:-apple-system,Roboto,\"Noto Sans JP\",sans-serif}</style></head>" +
            "<body><p>${escapeHtml(label)} ${escapeHtml(name)}</p>" +
            "${themeScript()}</body></html>"
    }

    private fun plainPage(
        text: String,
        name: String,
        theme: String,
        truncated: Boolean
    ): String {
        val shown = text.take(PLAIN_PAGE_MAX_CHARS)
        val notice = if (truncated || shown.length < text.length) {
            // Report what is actually displayed, not the 4 MiB read limit: a
            // 4 MiB document is cut to 200,000 characters by this fallback.
            "<p style=\"color:var(--muted)\">" +
                escapeHtml(getString(R.string.plain_page_truncated, shown.length)) +
                "</p>"
        } else {
            ""
        }
        return "<!DOCTYPE html><html data-theme=\"$theme\">" +
            "<head><meta charset=\"utf-8\">" +
            "<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">" +
            "<style>${pageStyleVars()}" +
            "body{margin:0;padding:16px;background:var(--bg);color:var(--fg);" +
            "font-family:-apple-system,Roboto,\"Noto Sans JP\",sans-serif}h1{font-size:1em;" +
            "color:var(--muted);margin:0 0 12px}pre{white-space:pre-wrap;word-break:break-word;" +
            "font-family:ui-monospace,Menlo,Consolas,monospace;font-size:12px;line-height:1.5}" +
            "code{background:var(--code-bg);border-radius:4px}</style>" +
            "</head><body><h1>${escapeHtml(name)}</h1>$notice" +
            "<pre>${escapeHtml(shown)}</pre>" +
            "${themeScript()}</body></html>"
    }

    /**
     * Minimal `qmdvApplyTheme` for the statically generated pages. The Rust
     * pages ship the full hook (Mermaid etc.); these pages only need the
     * `data-theme` switch so an in-app theme change does not leave a stale
     * palette behind.
     */
    private fun themeScript(): String =
        "<script>window.qmdvApplyTheme=function(m){var t=(m===\"amoled\")?\"amoled\":" +
            "((m===true||m===\"dark\")?\"dark\":\"light\");" +
            "document.documentElement.setAttribute(\"data-theme\",t);};</script>"

    /**
     * Theme variables shared by every statically generated page (loading,
     * error, plain-text fallback) so they follow `data-theme` exactly like the
     * Rust-rendered Markdown pages do.
     */
    private fun pageStyleVars(): String =
        ":root{--bg:#f6f7f9;--fg:#24292f;--muted:#57606a;--code-bg:#eceff3;" +
            "--surface-alt:#eceff3;--border:#c8d0da;--link:#0969da;" +
            "--inline-code-bg:rgba(140,149,159,0.22);--checker-a:rgba(127,127,127,0.14);" +
            "--checker-b:rgba(127,127,127,0.04)}" +
            "html[data-theme=\"dark\"]{--bg:#0d1117;--fg:#e6edf3;--muted:#9198a1;" +
            "--code-bg:#151b23;--surface-alt:#161b22;--border:#3d444d;--link:#4493f8;" +
            "--inline-code-bg:rgba(101,108,118,0.35);--checker-a:rgba(255,255,255,0.10);" +
            "--checker-b:rgba(255,255,255,0.03)}" +
            "html[data-theme=\"amoled\"]{--bg:#000000;--fg:#e6edf3;--muted:#8b949e;" +
            "--code-bg:#0a0d12;--surface-alt:#0a0d12;--border:#21262d;--link:#58a6ff;" +
            "--inline-code-bg:rgba(110,118,129,0.3);--checker-a:rgba(255,255,255,0.10);" +
            "--checker-b:rgba(255,255,255,0.03)}"

    private fun escapeHtml(text: String): String {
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

    // ------------------------------------------------------------------
    // WebView
    // ------------------------------------------------------------------

    private fun blockedResponse(): WebResourceResponse =
        WebResourceResponse(
            "text/plain",
            "utf-8",
            403,
            "Forbidden",
            emptyMap<String, String>(),
            ByteArrayInputStream(ByteArray(0))
        )

    /**
     * Only the local `appassets.androidplatform.net` origin is served (from the
     * APK's asset directory, `/local-media/` and the `/remote-media/` proxy).
     * Every direct external request from the WebView gets an empty 403; the
     * fetcher never runs on WebView's behalf except for tokenized
     * `/remote-media/<token>` URLs registered by the host.
     */
    private inner class QmdvWebViewClient : WebViewClientCompat() {

        override fun shouldInterceptRequest(
            view: WebView,
            request: WebResourceRequest
        ): WebResourceResponse? {
            val url = request.url
            // `loadDataWithBaseURL` renders from a `data:` document. Returning
            // a response for it would replace the page with a 403 error, so
            // non-network schemes are left to the WebView.
            val scheme = url.scheme?.lowercase(Locale.ROOT)
            // `loadDataWithBaseURL` renders the main document from a `data:`
            // URL; `about:blank` is the WebView's own empty document. Both
            // bypass the asset loader. Every other non-network scheme is
            // blocked like any other foreign request.
            if (scheme == "data" || scheme == "about") {
                return null
            }
            if (scheme != "https" && scheme != "http") {
                return blockedResponse()
            }
            if (!ASSET_HOST.equals(url.host, ignoreCase = true)) {
                return blockedResponse()
            }
            return assetLoader.shouldInterceptRequest(url) ?: blockedResponse()
        }

        override fun shouldOverrideUrlLoading(
            view: WebView,
            request: WebResourceRequest
        ): Boolean = handleNavigation(request.url)

        @Suppress("OVERRIDE_DEPRECATION", "DEPRECATION")
        override fun shouldOverrideUrlLoading(view: WebView, url: String): Boolean =
            handleNavigation(Uri.parse(url))

        override fun onPageFinished(view: WebView, url: String?) {
            // Ignore finishes that belong to another load (a fast tab switch)
            // or to the "読み込み中…" placeholder page.
            val finishedToken = parseLoadToken(url) ?: parseLoadToken(view.url)
            if (finishedToken != requestedPageToken) {
                return
            }
            // Same-document anchors fire onPageFinished again; only the first
            // finish of a load may restore scroll/search and re-apply settings.
            if (finishedToken == processedPageToken) {
                return
            }
            processedPageToken = finishedToken
            // A freshly loaded page cannot have its lightbox open.
            lightboxOpen = false
            updateBackCallback()
            // Apply the picker's theme / code-wrap choice again because a
            // freshly loaded page starts with its baked-in defaults.
            applyThemeToPage()
            applyWordWrap()
            applyPageWidth()
            applyHardBreaks()
            applyChapterBadge()
            if (pageIsPlaceholder) {
                // The real render is still running; the placeholder has no
                // reading position or search hits to restore.
                return
            }
            // The real document is now on screen: its scroll position may be
            // saved from here on.
            showingPlaceholder = false
            if (pendingScroll > 0) {
                // Physical pixels, matching `WebView.scrollY` in
                // `saveActiveScroll` (no CSS/logical conversion).
                val target = pendingScroll
                suppressChromeAutoHide()
                view.post { view.scrollTo(0, target) }
            }
            pendingScroll = 0
            if (pendingSearch.isNotEmpty()) {
                suppressChromeAutoHide()
                runSearch(pendingSearch)
            } else {
                view.clearMatches()
                searchCount.text = ""
                searchError.text = ""
                searchError.visibility = View.GONE
            }
        }

        /**
         * The renderer process died (OOM-killed by the system or a WebView
         * crash). Returning `true` means "handled"; the dead WebView must never
         * be reused. Recreating the Activity is the least crash-prone recovery:
         * `onDestroy` tears the renderer down while the view hierarchy is still
         * valid, and the new Activity restores the session (tabs + scroll).
         */
        override fun onRenderProcessGone(
            view: WebView,
            detail: RenderProcessGoneDetail
        ): Boolean {
            if (rendererGone) {
                return true
            }
            rendererGone = true
            if (!isFinishing && !isDestroyed) {
                // Record the offending tab so the recreated Activity shows a
                // safe error page instead of auto-loading it into a crash loop.
                crashGuard.mark(tabs.getOrNull(activeIndex)?.let { crashGuardKey(it) })
                saveActiveScroll()
                mainHandler.post {
                    if (!isFinishing && !isDestroyed) {
                        recreate()
                    }
                }
            }
            return true
        }
    }

    private fun parseLoadToken(url: String?): Long? {
        if (url.isNullOrEmpty()) {
            return null
        }
        return runCatching { Uri.parse(url).getQueryParameter(LOAD_TOKEN_PARAM) }
            .getOrNull()
            ?.toLongOrNull()
    }

    private fun handleNavigation(uri: Uri): Boolean {
        if (uri.scheme.isNullOrEmpty()) {
            return true
        }
        if (ExternalLinkPolicy.isSameDocumentAnchor(uri, ASSET_HOST)) {
            return false
        }
        if (!ExternalLinkPolicy.isAllowedExternalScheme(uri.toString())) {
            return true
        }
        ExternalLinkPolicy.launchExternalUri(this, uri) { messageResId ->
            showInfoSnackbar(getString(messageResId))
        }
        return true
    }

    private fun showInfoSnackbar(message: String) {
        if (isFinishing || isDestroyed || !::rootLayout.isInitialized) {
            return
        }
        Snackbar.make(rootLayout, message, Snackbar.LENGTH_SHORT).show()
    }

    private fun revertTaskInWebView(byteOffset: Int, checked: Boolean) {
        if (!::webView.isInitialized || isFinishing || isDestroyed) {
            return
        }
        webView.evaluateJavascript(
            "(function(){try{if(window.qmdvRevertTask){" +
                "window.qmdvRevertTask($byteOffset,$checked);}}catch(e){}})()",
            null
        )
    }

    private fun handleTaskToggleOutcome(
        tabId: Long,
        byteOffset: Int,
        checked: Boolean,
        outcome: TaskAndSourceHelper.TaskToggleOutcome
    ) {
        if (isFinishing || isDestroyed) {
            return
        }
        when (outcome) {
            is TaskAndSourceHelper.TaskToggleOutcome.Success -> {
                val liveTab = tabs.firstOrNull { it.id == tabId } ?: return
                liveTab.sourceUtf8Bytes = outcome.updatedSourceUtf8
                // Drop cached HTML so switching away and back reflects
                // the persisted file state rather than the initial render.
                liveTab.html = null
                if (tabs.getOrNull(activeIndex)?.id == tabId) {
                    activeSourceUtf8 = outcome.updatedSourceUtf8
                }
            }
            TaskAndSourceHelper.TaskToggleOutcome.Conflict,
            TaskAndSourceHelper.TaskToggleOutcome.Failed -> {
                tabs.firstOrNull { it.id == tabId }?.html = null
                if (tabs.getOrNull(activeIndex)?.id != tabId) {
                    return
                }
                revertTaskInWebView(byteOffset, !checked)
                if (outcome === TaskAndSourceHelper.TaskToggleOutcome.Conflict &&
                    ::rootLayout.isInitialized
                ) {
                    Snackbar.make(
                        rootLayout,
                        R.string.task_write_conflict,
                        Snackbar.LENGTH_LONG
                    ).setAction(R.string.reload_action) {
                        reloadActive()
                    }.show()
                } else {
                    showInfoSnackbar(getString(R.string.task_write_failed))
                }
            }
        }
    }

    /**
     * JavaScript bridge exposed as `window.QmdvAndroid` for:
     * 1. Editing GFM task-list checkboxes back into SAF `content://` documents.
     * 2. Extracting the verbatim original Markdown slice when copying text.
     */
    private inner class QmdvAndroidBridge {
        @android.webkit.JavascriptInterface
        fun toggleTask(byteOffset: Int, checked: Boolean) {
            runOnUiThread {
                if (isFinishing || isDestroyed) {
                    return@runOnUiThread
                }
                val tab = tabs.getOrNull(activeIndex)
                val uri = tab?.uri
                if (tab == null ||
                    !tab.isMarkdownDoc ||
                    uri == null ||
                    !uri.scheme.equals("content", ignoreCase = true) ||
                    byteOffset < 0
                ) {
                    revertTaskInWebView(byteOffset, !checked)
                    showInfoSnackbar(getString(R.string.task_write_unsupported))
                    return@runOnUiThread
                }
                val tabId = tab.id
                ioExecutor.execute {
                    val outcome = TaskAndSourceHelper.toggleTaskInSafUri(
                        contentResolver = contentResolver,
                        uri = uri,
                        byteOffset = byteOffset,
                        checked = checked
                    )
                    runOnUiThread {
                        handleTaskToggleOutcome(tabId, byteOffset, checked, outcome)
                    }
                }
            }
        }

        @android.webkit.JavascriptInterface
        fun extractSourceSlice(startByte: Int, endByte: Int): String? =
            TaskAndSourceHelper.extractSourceSliceFromBytes(activeSourceUtf8, startByte, endByte)
    }

    /**
     * Reports the page-local Mermaid lightbox state so the system back gesture
     * closes the overlay before it leaves the document.
     */
    private inner class LightboxBridge {
        @android.webkit.JavascriptInterface
        fun setLightboxOpen(open: Boolean) {
            // Called on a WebView-owned thread; touch UI state on the main one.
            runOnUiThread {
                if (isFinishing || isDestroyed) {
                    return@runOnUiThread
                }
                lightboxOpen = open
                updateBackCallback()
            }
        }
    }

    companion object {
        private const val ASSET_HOST = "appassets.androidplatform.net"
        private const val BASE_URL = "https://$ASSET_HOST/assets/"
        private const val WELCOME_ASSET = "welcome.md"
        /** Query key carrying the per-load token in `loadDataWithBaseURL`. */
        private const val LOAD_TOKEN_PARAM = "qmdv-load"
        private const val PLAIN_PAGE_MAX_CHARS = 200_000
        private const val MAX_CACHED_TAB_HTML = 3
        /** Total resident HTML chars across all cached tabs (~8 MiB UTF-16). */
        private const val MAX_CACHED_TAB_HTML_CHARS = 8_000_000L

        internal fun sanitizePresetTabWidth(width: Int): Int =
            ViewerSettingsStore.sanitizePresetTabWidth(width)

        internal fun isAllowedExternalScheme(uriString: String): Boolean =
            ExternalLinkPolicy.isAllowedExternalScheme(uriString)

        internal fun decodeUtf8StripBom(bytes: ByteArray): String =
            TaskAndSourceHelper.decodeUtf8StripBom(bytes)

        internal fun extractSourceSliceFromBytes(
            source: ByteArray?,
            startByte: Int,
            endByte: Int
        ): String? = TaskAndSourceHelper.extractSourceSliceFromBytes(source, startByte, endByte)

        internal data class SearchEvalResult(
            val count: Int,
            val active: Int,
            val error: String?
        )

        internal fun parseSearchResultJson(raw: String?): SearchEvalResult? {
            if (raw.isNullOrBlank() || raw == "null") {
                return null
            }
            return try {
                val obj = JSONObject(raw)
                val error = if (obj.isNull("error")) null else obj.optString("error").takeIf { it.isNotEmpty() }
                SearchEvalResult(
                    count = obj.optInt("count", 0).coerceAtLeast(0),
                    active = obj.optInt("active", -1),
                    error = error
                )
            } catch (_: Throwable) {
                null
            }
        }

        internal fun formatSearchResultCount(count: Int, active: Int): String = when {
            count <= 0 -> "0件"
            else -> "${(active + 1).coerceIn(1, count)}/$count"
        }
        private const val SESSION_SAVE_DEBOUNCE_MS = 300L
        private const val SESSION_SHUTDOWN_TIMEOUT_MS = 500L
        private const val CHROME_ANIM_MS = 180L
        private const val LOADING_BAR_DELAY_MS = 120L
        private const val CHROME_AUTOHIDE_SUPPRESS_MS = 600L

        /** Root `<html … data-theme="…">` only; CSS selectors stay untouched. */
        private val HTML_THEME_ATTRIBUTE =
            Regex("(<html\\b[^>]*\\bdata-theme=\")[^\"]*(\")")
    }
}

/**
 * Minimal clipboard bridge for the rendered pages. Only [copy] is exposed to
 * JavaScript; no file or network APIs are reachable from the WebView.
 */
class ClipboardBridge(private val context: Context) {
    @android.webkit.JavascriptInterface
    fun copy(text: String) {
        // `addJavascriptInterface` invokes this on a WebView binder thread; the
        // clipboard APIs must run on the UI thread.
        val activity = context as? android.app.Activity
        if (activity != null) {
            activity.runOnUiThread { copyToClipboard(activity, text) }
        } else {
            copyToClipboard(context, text)
        }
    }

    companion object {
        /**
         * Refuse oversized copies: `ClipboardManager.setPrimaryClip` sends the
         * text through Binder and throws `TransactionTooLargeException` above
         * the transaction buffer limit, which used to crash the app from the
         * rendered code page's "copy file" button. 512 KiB of UTF-16 code units
         * is well below that limit while still allowing normal documents.
         */
        const val MAX_CLIPBOARD_CHARS = 512 * 1024

        /**
         * Copy [text] and give the user feedback that matches the platform:
         * a confirm haptic on API 30+, plus a toast only up to API 32 because
         * Android 13's system clipboard overlay already confirms the copy.
         */
        fun copyToClipboard(context: Context, text: String) {
            val activity = context as? android.app.Activity
            val copyAndFeedback = Runnable {
                if (text.length > MAX_CLIPBOARD_CHARS) {
                    // Never truncate silently: the page's copy button must not
                    // claim success for a partial document.
                    android.widget.Toast.makeText(
                        context,
                        context.getString(
                            R.string.copy_too_large,
                            text.length,
                            MAX_CLIPBOARD_CHARS
                        ),
                        android.widget.Toast.LENGTH_LONG
                    ).show()
                    return@Runnable
                }
                val manager = context.getSystemService(Context.CLIPBOARD_SERVICE) as android.content.ClipboardManager
                try {
                    manager.setPrimaryClip(android.content.ClipData.newPlainText("qmdv", text))
                } catch (error: Exception) {
                    // TransactionTooLargeException is a checked RemoteException;
                    // OEMs also throw RuntimeException variants here.
                    android.widget.Toast.makeText(
                        context,
                        R.string.copy_failed,
                        android.widget.Toast.LENGTH_SHORT
                    ).show()
                    return@Runnable
                }
                activity?.window?.decorView?.performHapticFeedback(
                    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                        HapticFeedbackConstants.CONFIRM
                    } else {
                        HapticFeedbackConstants.KEYBOARD_TAP
                    }
                )
                if (Build.VERSION.SDK_INT <= Build.VERSION_CODES.S_V2) {
                    android.widget.Toast.makeText(
                        context,
                        "コピーしました",
                        android.widget.Toast.LENGTH_SHORT
                    ).show()
                }
            }
            if (activity != null) {
                activity.runOnUiThread(copyAndFeedback)
            } else {
                copyAndFeedback.run()
            }
        }
    }
}
