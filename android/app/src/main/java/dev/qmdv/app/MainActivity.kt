package dev.qmdv.app

import android.content.ActivityNotFoundException
import android.content.Context
import android.content.Intent
import android.content.SharedPreferences
import android.content.res.ColorStateList
import android.content.res.Configuration
import android.graphics.Color
import android.graphics.drawable.GradientDrawable
import android.net.Uri
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.provider.OpenableColumns
import android.text.Editable
import android.text.TextUtils
import android.text.TextWatcher
import android.view.Gravity
import android.view.KeyEvent
import android.view.Menu
import android.view.MenuItem
import android.view.View
import android.view.ViewGroup
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.InputMethodManager
import android.webkit.WebResourceRequest
import android.webkit.WebResourceResponse
import android.webkit.WebSettings
import android.webkit.WebView
import android.widget.Button
import android.widget.EditText
import android.widget.HorizontalScrollView
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.TextView
import android.widget.Toast
import androidx.activity.OnBackPressedCallback
import androidx.activity.result.contract.ActivityResultContracts
import androidx.appcompat.app.ActionBarDrawerToggle
import androidx.appcompat.app.AppCompatActivity
import androidx.appcompat.app.AppCompatDelegate
import androidx.appcompat.widget.Toolbar
import androidx.core.content.ContextCompat
import androidx.core.view.GravityCompat
import androidx.core.view.ViewCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.widget.ImageViewCompat
import androidx.core.widget.TextViewCompat
import androidx.documentfile.provider.DocumentFile
import androidx.drawerlayout.widget.DrawerLayout
import androidx.recyclerview.widget.LinearLayoutManager
import androidx.recyclerview.widget.RecyclerView
import androidx.webkit.WebViewAssetLoader
import androidx.webkit.WebViewClientCompat
import org.json.JSONArray
import org.json.JSONObject
import java.io.ByteArrayInputStream
import java.io.ByteArrayOutputStream
import java.io.InputStream
import java.util.Locale
import java.util.concurrent.Executors

/**
 * qmdv for Android: tabbed, read-only Markdown/code viewer backed by the Rust
 * renderer and an offline WebView (bundled Mermaid + KaTeX).
 */
class MainActivity : AppCompatActivity() {

    private lateinit var toolbar: Toolbar
    private lateinit var drawerLayout: DrawerLayout
    private lateinit var mainContent: LinearLayout
    private lateinit var drawerPanel: LinearLayout
    private lateinit var drawerToggle: ActionBarDrawerToggle
    private lateinit var webView: WebView
    private lateinit var tabScroll: HorizontalScrollView
    private lateinit var tabBar: LinearLayout
    private lateinit var searchBar: LinearLayout
    private lateinit var searchInput: EditText
    private lateinit var searchCount: TextView
    private lateinit var searchDivider: View
    private lateinit var treeList: RecyclerView
    private lateinit var outlineList: RecyclerView
    private lateinit var drawerHint: TextView
    private lateinit var drawerTitle: TextView
    private lateinit var drawerSubtitle: TextView
    private lateinit var treeModeButton: Button
    private lateinit var outlineModeButton: Button
    private lateinit var treeAdapter: TreeAdapter
    private lateinit var outlineAdapter: OutlineAdapter

    private val tabs = mutableListOf<DocTab>()
    private var activeIndex = -1
    private var nextTabId = 1L
    private var darkTheme = false
    private var manualTheme = false
    /** Lightweight persisted settings (theme + WebView text zoom). */
    private val preferences: SharedPreferences by lazy {
        getSharedPreferences("qmdv_settings", MODE_PRIVATE)
    }
    private var textZoomPercent = 100
    private var pendingScroll = 0
    private var pendingSearch = ""
    private var suppressSearchWatcher = false
    private var backCallback: OnBackPressedCallback? = null

    private val renderExecutor = Executors.newSingleThreadExecutor()
    private val ioExecutor = Executors.newSingleThreadExecutor()
    private val mainHandler = Handler(Looper.getMainLooper())
    private var searchDebounce: Runnable? = null

    private var treeRoot: DocumentFile? = null
    private val expandedTreeKeys = mutableSetOf<String>()
    private var drawerMode = DrawerMode.TREE

    private val assetLoader: WebViewAssetLoader by lazy {
        WebViewAssetLoader.Builder()
            .setDomain(ASSET_HOST)
            .addPathHandler("/assets/", WebViewAssetLoader.AssetsPathHandler(this))
            .build()
    }

    private val openDocumentLauncher =
        registerForActivityResult(ActivityResultContracts.OpenDocument()) { uri ->
            if (uri != null) {
                persistRead(uri)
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
        // Apply the saved light/dark choice before the first inflation so the
        // neutral chrome uses the matching color resources immediately.
        val savedTheme = preferences.getString("theme", "system")
        AppCompatDelegate.setDefaultNightMode(
            when (savedTheme) {
                "light" -> AppCompatDelegate.MODE_NIGHT_NO
                "dark" -> AppCompatDelegate.MODE_NIGHT_YES
                else -> AppCompatDelegate.MODE_NIGHT_FOLLOW_SYSTEM
            }
        )
        setContentView(R.layout.activity_main)

        toolbar = findViewById(R.id.toolbar)
        drawerLayout = findViewById(R.id.drawerLayout)
        mainContent = findViewById(R.id.mainContent)
        drawerPanel = findViewById(R.id.drawerPanel)
        webView = findViewById(R.id.webView)
        tabScroll = findViewById(R.id.tabScroll)
        tabBar = findViewById(R.id.tabBar)
        searchBar = findViewById(R.id.searchBar)
        searchInput = findViewById(R.id.searchInput)
        searchCount = findViewById(R.id.searchCount)
        searchDivider = findViewById(R.id.searchDivider)
        treeList = findViewById(R.id.treeList)
        outlineList = findViewById(R.id.outlineList)
        drawerHint = findViewById(R.id.drawerHint)
        drawerTitle = findViewById(R.id.drawerTitle)
        drawerSubtitle = findViewById(R.id.drawerSubtitle)
        treeModeButton = findViewById(R.id.treeModeButton)
        outlineModeButton = findViewById(R.id.outlineModeButton)

        darkTheme = isSystemDark()
        if (savedTheme == "light" || savedTheme == "dark") {
            darkTheme = savedTheme == "dark"
            manualTheme = true
        }
        textZoomPercent = preferences.getInt("text_zoom", 100).coerceIn(80, 200)
        setSupportActionBar(toolbar)
        setupInsets()
        setupWebView()
        setupSearch()
        setupDrawer()
        setupBackNavigation()

        drawerToggle = ActionBarDrawerToggle(
            this,
            drawerLayout,
            toolbar,
            R.string.drawer_open,
            R.string.drawer_close
        )
        drawerLayout.addDrawerListener(drawerToggle)
        drawerToggle.syncState()

        if (savedInstanceState == null) {
            handleIntent(intent)
        }
        if (tabs.isEmpty()) {
            ensureWelcomeTab()
        }
        refreshUi()
        applyChromeTheme()
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        handleIntent(intent)
        refreshUi()
    }

    override fun onResume() {
        super.onResume()
        backCallback?.isEnabled = true
    }

    override fun onPause() {
        saveActiveScroll()
        super.onPause()
    }

    override fun onDestroy() {
        renderExecutor.shutdownNow()
        ioExecutor.shutdownNow()
        mainHandler.removeCallbacksAndMessages(null)
        // Detach before destroying so the WebView's internal views are torn down
        // while its parent still exists (destroying an attached WebView is
        // undefined behaviour on some OEM WebView builds).
        (webView.parent as? ViewGroup)?.removeView(webView)
        webView.stopLoading()
        webView.webViewClient = WebViewClientCompat()
        webView.destroy()
        super.onDestroy()
    }

    override fun onConfigurationChanged(newConfig: Configuration) {
        super.onConfigurationChanged(newConfig)
        if (!manualTheme) {
            val dark = (newConfig.uiMode and Configuration.UI_MODE_NIGHT_MASK) ==
                Configuration.UI_MODE_NIGHT_YES
            if (dark != darkTheme) {
                darkTheme = dark
                rerenderForTheme()
            }
        }
        // `uiMode` is handled in-place (the manifest keeps the Activity), so
        // existing views keep their inflated colors; re-apply the palette.
        applyChromeTheme()
    }

    // ------------------------------------------------------------------
    // Menu
    // ------------------------------------------------------------------

    override fun onCreateOptionsMenu(menu: Menu): Boolean {
        menuInflater.inflate(R.menu.main_menu, menu)
        return true
    }

    override fun onOptionsItemSelected(item: MenuItem): Boolean {
        if (::drawerToggle.isInitialized && drawerToggle.onOptionsItemSelected(item)) {
            return true
        }
        when (item.itemId) {
            R.id.action_open_file -> {
                openDocumentLauncher.launch(arrayOf("*/*"))
                return true
            }
            R.id.action_open_folder -> {
                openTreeLauncher.launch(null)
                return true
            }
            R.id.action_search -> {
                openSearch()
                return true
            }
            R.id.action_theme -> {
                toggleTheme()
                return true
            }
            R.id.action_theme_system -> {
                useSystemTheme()
                return true
            }
            R.id.action_zoom_in -> {
                changeTextZoom(10)
                return true
            }
            R.id.action_zoom_out -> {
                changeTextZoom(-10)
                return true
            }
            R.id.action_reload -> {
                reloadActive()
                return true
            }
            R.id.action_close_tab -> {
                closeTab(activeIndex)
                return true
            }
            R.id.action_toggle_sidebar -> {
                val next = if (drawerMode == DrawerMode.TREE) DrawerMode.OUTLINE else DrawerMode.TREE
                setDrawerMode(next)
                drawerLayout.openDrawer(GravityCompat.START)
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

    // ------------------------------------------------------------------
    // Setup
    // ------------------------------------------------------------------

    private fun setupInsets() {
        ViewCompat.setOnApplyWindowInsetsListener(drawerLayout) { _, insets ->
            val bars = insets.getInsets(WindowInsetsCompat.Type.systemBars())
            val ime = insets.getInsets(WindowInsetsCompat.Type.ime())
            mainContent.setPadding(bars.left, bars.top, bars.right, maxOf(bars.bottom, ime.bottom))
            drawerPanel.setPadding(bars.left, bars.top, bars.right, bars.bottom)
            insets
        }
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
            blockNetworkImage = true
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
        webView.setBackgroundColor(pageBackground())
        webView.isLongClickable = true
        webView.isFocusable = true
        webView.webViewClient = QmdvWebViewClient()
        webView.setFindListener(WebView.FindListener { activeMatch, total, _ ->
            // `activeMatch` is 0-based (-1 when nothing is active).
            searchCount.text = when {
                total <= 0 -> "0件"
                else -> "${(activeMatch + 1).coerceIn(1, total)}/$total"
            }
        })
    }

    private fun setupSearch() {
        findViewById<View>(R.id.searchPrev).setOnClickListener {
            if (pendingSearch.isNotEmpty()) {
                webView.findNext(false)
            }
        }
        findViewById<View>(R.id.searchNext).setOnClickListener {
            if (pendingSearch.isNotEmpty()) {
                webView.findNext(true)
            }
        }
        findViewById<View>(R.id.searchClose).setOnClickListener { closeSearch() }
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

    /** Set the search field without letting the watcher fire a search. */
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

    private fun setupDrawer() {
        treeAdapter = TreeAdapter { row ->
            if (row.isDirectory) {
                toggleTree(row.key)
            } else {
                drawerLayout.closeDrawers()
                openUri(row.uri)
            }
        }
        treeList.layoutManager = LinearLayoutManager(this)
        treeList.adapter = treeAdapter

        outlineAdapter = OutlineAdapter { item -> scrollToOutline(item) }
        outlineList.layoutManager = LinearLayoutManager(this)
        outlineList.adapter = outlineAdapter

        findViewById<View>(R.id.treeModeButton).setOnClickListener {
            setDrawerMode(DrawerMode.TREE)
        }
        findViewById<View>(R.id.outlineModeButton).setOnClickListener {
            setDrawerMode(DrawerMode.OUTLINE)
        }
        findViewById<View>(R.id.drawerClose).setOnClickListener {
            drawerLayout.closeDrawers()
        }
        setDrawerMode(DrawerMode.TREE)
    }

    private fun setupBackNavigation() {
        val callback = object : OnBackPressedCallback(true) {
            override fun handleOnBackPressed() {
                when {
                    drawerLayout.isDrawerOpen(GravityCompat.START) -> drawerLayout.closeDrawers()
                    searchBar.visibility == View.VISIBLE -> closeSearch()
                    tabs.size > 1 -> closeTab(activeIndex)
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

    // ------------------------------------------------------------------
    // Tabs
    // ------------------------------------------------------------------

    private fun ensureWelcomeTab() {
        if (tabs.isNotEmpty()) {
            return
        }
        val tab = DocTab(
            id = nextTabId++,
            uri = null,
            assetName = "welcome.md",
            name = "ようこそ",
            html = null,
            toc = emptyList(),
            scrollY = 0,
            searchQuery = "",
            renderToken = 0,
            renderedDark = darkTheme
        )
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
        val existing = tabs.indexOfFirst { it.uri == uri }
        if (existing >= 0) {
            selectTab(existing)
            return
        }
        val name = displayName(uri) ?: "document"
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
        tabs.add(tab)
        activeIndex = tabs.lastIndex
        rebuildTabBar(scrollToEnd = true)
        supportActionBar?.title = name
        showTab(tab)
        updateOutline()
    }

    private fun selectTab(index: Int) {
        if (index !in tabs.indices) {
            return
        }
        if (index != activeIndex) {
            saveActiveScroll()
            activeIndex = index
            val tab = tabs[index]
            rebuildTabBar()
            supportActionBar?.title = tab.name
            showTab(tab)
            updateOutline()
        }
        drawerLayout.closeDrawers()
    }

    private fun closeTab(index: Int) {
        if (index !in tabs.indices) {
            return
        }
        val wasActive = index == activeIndex
        if (wasActive) {
            saveActiveScroll()
        }
        tabs.removeAt(index)
        if (tabs.isEmpty()) {
            activeIndex = -1
            ensureWelcomeTab()
            rebuildTabBar()
            return
        }
        when {
            index < activeIndex -> activeIndex -= 1
            index == activeIndex -> activeIndex = activeIndex.coerceAtMost(tabs.size - 1)
        }
        rebuildTabBar()
        if (wasActive) {
            val tab = tabs[activeIndex]
            supportActionBar?.title = tab.name
            showTab(tab)
            updateOutline()
        }
    }

    private fun rebuildTabBar(scrollToEnd: Boolean = false) {
        tabBar.removeAllViews()
        val surface = ContextCompat.getColor(this, R.color.qmdv_surface)
        val border = ContextCompat.getColor(this, R.color.qmdv_border)
        val muted = ContextCompat.getColor(this, R.color.qmdv_muted)
        val accent = ContextCompat.getColor(this, R.color.qmdv_accent)
        val tabCornerRadius = dp(this, 8).toFloat()
        val tabBorderWidth = dp(this, 1).coerceAtLeast(1)
        tabs.forEachIndexed { index, tab ->
            val isActive = index == activeIndex
            val tabView = LinearLayout(this).apply {
                orientation = LinearLayout.HORIZONTAL
                gravity = Gravity.CENTER_VERTICAL
                setPadding(dp(this@MainActivity, 10), 0, dp(this@MainActivity, 2), 0)
                background = GradientDrawable().apply {
                    setColor(if (isActive) surface else Color.TRANSPARENT)
                    cornerRadius = tabCornerRadius
                    if (isActive) {
                        setStroke(tabBorderWidth, border)
                    }
                }
                layoutParams = LinearLayout.LayoutParams(
                    ViewGroup.LayoutParams.WRAP_CONTENT,
                    ViewGroup.LayoutParams.MATCH_PARENT
                ).apply { marginEnd = dp(this@MainActivity, 4) }
                isClickable = true
                setOnClickListener { selectTab(index) }
            }
            val title = TextView(this).apply {
                text = tab.name
                maxWidth = dp(this@MainActivity, 160)
                isSingleLine = true
                ellipsize = TextUtils.TruncateAt.END
                setTextColor(if (isActive) accent else muted)
                textSize = 13f
            }
            val close = ImageView(this).apply {
                setImageResource(R.drawable.ic_lucide_x)
                ImageViewCompat.setImageTintList(this, ColorStateList.valueOf(muted))
                contentDescription = getString(R.string.tab_close)
                setPadding(
                    dp(this@MainActivity, 8),
                    dp(this@MainActivity, 8),
                    dp(this@MainActivity, 8),
                    dp(this@MainActivity, 8)
                )
                isClickable = true
                setOnClickListener { closeTab(index) }
            }
            tabView.addView(title)
            tabView.addView(
                close,
                LinearLayout.LayoutParams(
                    dp(this@MainActivity, 32),
                    dp(this@MainActivity, 32)
                )
            )
            tabBar.addView(tabView)
        }
        val add = ImageView(this).apply {
            setImageResource(R.drawable.ic_lucide_copy_plus)
            ImageViewCompat.setImageTintList(this, ColorStateList.valueOf(accent))
            contentDescription = getString(R.string.new_tab)
            scaleType = ImageView.ScaleType.CENTER_INSIDE
            setPadding(
                dp(this@MainActivity, 10),
                dp(this@MainActivity, 6),
                dp(this@MainActivity, 10),
                dp(this@MainActivity, 6)
            )
            isClickable = true
            setOnClickListener { openDocumentLauncher.launch(arrayOf("*/*")) }
            layoutParams = LinearLayout.LayoutParams(
                dp(this@MainActivity, 40),
                ViewGroup.LayoutParams.MATCH_PARENT
            )
        }
        tabBar.addView(add)
        if (scrollToEnd) {
            tabScroll.post { tabScroll.fullScroll(View.FOCUS_RIGHT) }
        }
    }

    private fun showTab(tab: DocTab) {
        if (tab.renderedDark != darkTheme) {
            // Syntax highlight colours are baked into the HTML, so a theme
            // change invalidates the cached page.
            tab.html = null
        }
        if (tab.html == null) {
            tab.renderedDark = darkTheme
            val placeholder = placeholderHtml("読み込み中…", tab.name, darkTheme)
            tab.html = placeholder
            pendingScroll = tab.scrollY
            pendingSearch = tab.searchQuery
            setSearchTextSilently(tab.searchQuery)
            webView.loadDataWithBaseURL(BASE_URL, placeholder, "text/html", "utf-8", null)
            renderTab(tab)
            return
        }
        val cached = tab.html ?: return
        pendingScroll = tab.scrollY
        pendingSearch = tab.searchQuery
        setSearchTextSilently(tab.searchQuery)
        webView.loadDataWithBaseURL(BASE_URL, cached, "text/html", "utf-8", null)
    }

    private fun saveActiveScroll() {
        tabs.getOrNull(activeIndex)?.let { tab ->
            tab.scrollY = webView.scrollY.coerceAtLeast(0)
        }
    }

    /**
     * Keep at most [MAX_CACHED_TAB_HTML] rendered pages resident. The others
     * re-render when selected, trading a little CPU for a bounded heap.
     */
    private fun trimTabHtmlCache() {
        val cached = tabs.filter { it.html != null }.sortedByDescending { it.renderToken }
        cached.drop(MAX_CACHED_TAB_HTML).forEach { it.html = null }
    }

    private fun refreshUi() {
        rebuildTabBar()
        supportActionBar?.title = tabs.getOrNull(activeIndex)?.name ?: getString(R.string.app_name)
        updateOutline()
        setDrawerMode(drawerMode)
    }

    // ------------------------------------------------------------------
    // Rendering
    // ------------------------------------------------------------------

    private fun renderTab(tab: DocTab) {
        val token = ++tab.renderToken
        val dark = darkTheme
        val name = tab.name
        renderExecutor.execute {
            var html: String
            var toc: List<TocItem> = emptyList()
            try {
                val bytes = readTabBytes(tab)
                    ?: throw IllegalStateException("ファイルを読み込めませんでした")
                if (isProbablyBinary(bytes)) {
                    html = messagePage(
                        "バイナリファイル",
                        "${name}（${bytes.size} バイト）は表示できません",
                        dark
                    )
                } else {
                    var text = String(bytes, Charsets.UTF_8)
                    if (text.startsWith("\uFEFF")) {
                        text = text.substring(1)
                    }
                    // Asset pages (welcome.md) keep a display name without an
                    // extension; classify by the asset file name in that case.
                    if (isMarkdownName(tab.assetName ?: name)) {
                        val json = NativeBridge.renderMarkdownJsonOrNull(text, dark)
                        val rendered = if (json != null) {
                            runCatching { JSONObject(json) }.getOrNull()
                        } else {
                            null
                        }
                        val body = rendered?.optString("html").orEmpty()
                        if (body.isNotEmpty()) {
                            html = body
                            toc = parseToc(rendered)
                        } else {
                            html = plainPage(text, name, dark)
                        }
                    } else {
                        html = NativeBridge.renderCodeHtmlOrNull(text, name, dark)
                            ?: plainPage(text, name, dark)
                    }
                }
            } catch (error: Throwable) {
                html = messagePage("表示できませんでした", error.message ?: name, dark)
            }
            runOnUiThread {
                if (isFinishing || isDestroyed) {
                    return@runOnUiThread
                }
                if (tab.renderToken != token || tabs.none { it.id == tab.id }) {
                    return@runOnUiThread
                }
                tab.html = html
                tab.toc = toc
                tab.renderedDark = dark
                trimTabHtmlCache()
                if (tabs.getOrNull(activeIndex)?.id == tab.id) {
                    pendingScroll = tab.scrollY
                    pendingSearch = tab.searchQuery
                    setSearchTextSilently(tab.searchQuery)
                    webView.loadDataWithBaseURL(BASE_URL, html, "text/html", "utf-8", null)
                }
                rebuildTabBar()
                updateOutline()
            }
        }
    }

    private fun reloadActive() {
        val tab = tabs.getOrNull(activeIndex) ?: return
        tab.scrollY = 0
        renderTab(tab)
    }

    private fun readTabBytes(tab: DocTab): ByteArray? {
        val asset = tab.assetName
        if (asset != null) {
            return assets.open(asset).use { readLimited(it) }
        }
        val uri = tab.uri ?: return null
        return contentResolver.openInputStream(uri)?.use { readLimited(it) }
    }

    private fun readLimited(input: InputStream): ByteArray {
        val output = ByteArrayOutputStream()
        val buffer = ByteArray(64 * 1024)
        var total = 0
        while (true) {
            val read = input.read(buffer)
            if (read <= 0) {
                break
            }
            total += read
            if (total > MAX_FILE_BYTES) {
                throw IllegalStateException("ファイルが大きすぎます（最大 4MB）")
            }
            output.write(buffer, 0, read)
        }
        return output.toByteArray()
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

    private fun toggleTheme() {
        darkTheme = !darkTheme
        manualTheme = true
        AppCompatDelegate.setDefaultNightMode(
            if (darkTheme) AppCompatDelegate.MODE_NIGHT_YES else AppCompatDelegate.MODE_NIGHT_NO
        )
        preferences.edit()
            .putString("theme", if (darkTheme) "dark" else "light")
            .apply()
        rerenderForTheme()
        applyChromeTheme()
    }

    /** Follow the OS light/dark preference again. */
    private fun useSystemTheme() {
        manualTheme = false
        AppCompatDelegate.setDefaultNightMode(AppCompatDelegate.MODE_NIGHT_FOLLOW_SYSTEM)
        preferences.edit().putString("theme", "system").apply()
        val dark = isSystemDark()
        if (dark != darkTheme) {
            darkTheme = dark
            rerenderForTheme()
        }
        applyChromeTheme()
    }

    /**
     * Re-apply the neutral chrome palette to already-inflated views. `uiMode`
     * config changes are handled in-place, so resource colors are not
     * re-resolved automatically for existing backgrounds/text.
     */
    private fun applyChromeTheme() {
        if (!::toolbar.isInitialized) {
            return
        }
        val surface = ContextCompat.getColor(this, R.color.qmdv_surface)
        val surfaceAlt = ContextCompat.getColor(this, R.color.qmdv_surface_alt)
        val text = ContextCompat.getColor(this, R.color.qmdv_text)
        val muted = ContextCompat.getColor(this, R.color.qmdv_muted)
        val border = ContextCompat.getColor(this, R.color.qmdv_border)
        window.decorView.setBackgroundColor(surface)
        drawerLayout.setBackgroundColor(surface)
        toolbar.setBackgroundColor(surface)
        toolbar.setTitleTextColor(text)
        tabScroll.setBackgroundColor(surfaceAlt)
        tabBar.setBackgroundColor(surfaceAlt)
        searchBar.setBackgroundColor(surface)
        searchDivider.setBackgroundColor(border)
        drawerPanel.setBackgroundColor(surface)
        drawerTitle.setTextColor(text)
        drawerSubtitle.setTextColor(muted)
        webView.setBackgroundColor(pageBackground())
        WindowCompat.getInsetsController(window, window.decorView).apply {
            isAppearanceLightStatusBars = !darkTheme
            isAppearanceLightNavigationBars = !darkTheme
        }
        setDrawerMode(drawerMode)
        rebuildTabBar()
        invalidateOptionsMenu()
    }

    /** WebView text zoom (80%..200%) persisted across launches. */
    private fun changeTextZoom(delta: Int) {
        textZoomPercent = (textZoomPercent + delta).coerceIn(80, 200)
        webView.settings.textZoom = textZoomPercent
        preferences.edit().putInt("text_zoom", textZoomPercent).apply()
    }

    /**
     * Re-render the active tab for the current theme and drop stale cached
     * pages so inactive tabs re-render on selection. The reading position is
     * preserved (`saveActiveScroll` + `pendingScroll`).
     */
    private fun rerenderForTheme() {
        saveActiveScroll()
        webView.setBackgroundColor(pageBackground())
        val tab = tabs.getOrNull(activeIndex) ?: return
        tab.html = null
        tab.renderedDark = !darkTheme
        showTab(tab)
    }

    private fun applyThemeToPage() {
        webView.setBackgroundColor(pageBackground())
        webView.evaluateJavascript(
            "(function(){try{if(window.qmdvApplyTheme){window.qmdvApplyTheme($darkTheme);}}catch(e){}})()",
            null
        )
    }

    private fun pageBackground(): Int =
        if (darkTheme) Color.rgb(0x0d, 0x11, 0x17) else Color.WHITE

    private fun isSystemDark(): Boolean =
        (resources.configuration.uiMode and Configuration.UI_MODE_NIGHT_MASK) ==
            Configuration.UI_MODE_NIGHT_YES

    // ------------------------------------------------------------------
    // Search
    // ------------------------------------------------------------------

    private fun openSearch() {
        searchBar.visibility = View.VISIBLE
        searchDivider.visibility = View.VISIBLE
        val tab = tabs.getOrNull(activeIndex)
        pendingSearch = tab?.searchQuery.orEmpty()
        setSearchTextSilently(pendingSearch)
        searchInput.setSelection(searchInput.text.length)
        searchInput.requestFocus()
        showKeyboard(searchInput)
    }

    private fun closeSearch() {
        searchDebounce?.let { mainHandler.removeCallbacks(it) }
        searchBar.visibility = View.GONE
        searchDivider.visibility = View.GONE
        pendingSearch = ""
        searchCount.text = ""
        tabs.getOrNull(activeIndex)?.searchQuery = ""
        webView.clearMatches()
        hideKeyboard()
    }

    private fun runSearch(query: String) {
        val tab = tabs.getOrNull(activeIndex) ?: return
        tab.searchQuery = query
        if (query.isEmpty()) {
            webView.clearMatches()
            searchCount.text = ""
            return
        }
        webView.findAllAsync(query)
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
    // Navigation drawer (SAF tree + outline)
    // ------------------------------------------------------------------

    private fun setDrawerMode(mode: DrawerMode) {
        drawerMode = mode
        val accent = ContextCompat.getColor(this, R.color.qmdv_accent)
        val muted = ContextCompat.getColor(this, R.color.qmdv_muted)
        styleSegmentButton(treeModeButton, mode == DrawerMode.TREE, accent, muted)
        styleSegmentButton(outlineModeButton, mode == DrawerMode.OUTLINE, accent, muted)
        treeList.visibility = if (mode == DrawerMode.TREE) View.VISIBLE else View.GONE
        outlineList.visibility = if (mode == DrawerMode.OUTLINE) View.VISIBLE else View.GONE
        drawerHint.text = when (mode) {
            DrawerMode.TREE -> if (treeRoot == null) {
                "メニューの「フォルダを開く」からツリーを開始できます"
            } else {
                "フォルダ内のファイルをタップで開きます"
            }
            DrawerMode.OUTLINE -> "見出しをタップするとその位置へスクロールします"
        }
        if (mode == DrawerMode.OUTLINE) {
            updateOutline()
        }
    }

    /** Segmented-control styling: accent text + pill when active, muted when not. */
    private fun styleSegmentButton(
        button: Button,
        active: Boolean,
        activeColor: Int,
        inactiveColor: Int
    ) {
        val color = if (active) activeColor else inactiveColor
        button.setTextColor(color)
        if (active) {
            button.setBackgroundResource(R.drawable.bg_segment_active)
        } else {
            button.setBackgroundColor(Color.TRANSPARENT)
        }
        // Tint via the compound-drawable tint list so the shared vector's
        // constant state is not mutated (the toolbar uses the same drawable).
        TextViewCompat.setCompoundDrawableTintList(button, ColorStateList.valueOf(color))
    }

    private fun updateOutline() {
        if (!::outlineAdapter.isInitialized) {
            return
        }
        outlineAdapter.submit(tabs.getOrNull(activeIndex)?.toc.orEmpty())
    }

    private fun scrollToOutline(item: TocItem) {
        val slug = JSONObject.quote(item.slug)
        webView.evaluateJavascript(
            "(function(){try{return !!(window.qmdvScrollToAnchor && window.qmdvScrollToAnchor($slug));}catch(e){return false;}})()",
            null
        )
        drawerLayout.closeDrawers()
    }

    private fun setTreeRoot(uri: Uri) {
        persistRead(uri)
        treeRoot = DocumentFile.fromTreeUri(this, uri)
        expandedTreeKeys.clear()
        setDrawerMode(DrawerMode.TREE)
        rebuildTreeAsync()
        drawerLayout.openDrawer(GravityCompat.START)
    }

    private fun toggleTree(key: String) {
        if (!expandedTreeKeys.remove(key)) {
            expandedTreeKeys.add(key)
        }
        rebuildTreeAsync()
    }

    private fun rebuildTreeAsync() {
        val root = treeRoot
        if (root == null) {
            treeAdapter.submit(emptyList())
            return
        }
        val expanded = expandedTreeKeys.toSet()
        ioExecutor.execute {
            val rows = ArrayList<TreeRow>()
            try {
                collectTreeRows(root, 0, expanded, rows)
            } catch (_: Throwable) {
                // A revoked SAF permission or an unreadable folder simply ends
                // the tree at the last level that could be listed.
            }
            runOnUiThread {
                if (isFinishing || isDestroyed) {
                    return@runOnUiThread
                }
                treeAdapter.submit(rows)
            }
        }
    }

    private fun collectTreeRows(
        dir: DocumentFile,
        depth: Int,
        expanded: Set<String>,
        out: MutableList<TreeRow>
    ) {
        if (depth > 24 || out.size > 4000) {
            return
        }
        val children = try {
            dir.listFiles()
        } catch (_: Throwable) {
            return
        }
        // Cache the Binder-backed metadata once per child: sorting used to call
        // `isDirectory` / `name` O(N log N) times over IPC.
        val entries = children
            .map { Triple(it, it.isDirectory, it.name ?: "") }
            .sortedWith(
                compareByDescending<Triple<DocumentFile, Boolean, String>> { it.second }
                    .thenBy { it.third.lowercase(Locale.ROOT) }
            )
        for ((child, isDirectory, name) in entries) {
            if (out.size > 4000) {
                return
            }
            val key = child.uri.toString()
            val isExpanded = expanded.contains(key)
            out.add(
                TreeRow(
                    uri = child.uri,
                    name = name.ifEmpty { "(無名)" },
                    depth = depth,
                    isDirectory = isDirectory,
                    expanded = isExpanded,
                    key = key
                )
            )
            if (isDirectory && isExpanded) {
                collectTreeRows(child, depth + 1, expanded, out)
            }
        }
    }

    // ------------------------------------------------------------------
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
            persistRead(uri)
            openUri(uri)
        }
    }

    private fun persistRead(uri: Uri) {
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

    private fun displayName(uri: Uri): String? {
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

    private fun isMarkdownName(name: String): Boolean {
        val extension = name.substringAfterLast('.', "").lowercase(Locale.ROOT)
        return extension in setOf("md", "markdown", "mdown", "mkd", "mkdn", "mdx", "mdtxt", "mdtext")
    }

    private fun isProbablyBinary(bytes: ByteArray): Boolean {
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

    // ------------------------------------------------------------------
    // Static HTML helpers (loading / error / fallback pages)
    // ------------------------------------------------------------------

    private fun messagePage(title: String, body: String, dark: Boolean): String {
        return "<!DOCTYPE html><html data-theme=\"${if (dark) "dark" else "light"}\">" +
            "<head><meta charset=\"utf-8\">" +
            "<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">" +
            "<style>${pageStyleVars()}" +
            "body{margin:0;padding:24px;background:var(--bg);color:var(--fg);" +
            "font-family:-apple-system,Roboto,\"Noto Sans JP\",sans-serif;line-height:1.6}" +
            "h1{font-size:1.2em;margin:0 0 12px}p{color:var(--muted);margin:0}</style></head>" +
            "<body><h1>${escapeHtml(title)}</h1><p>${escapeHtml(body)}</p></body></html>"
    }

    private fun placeholderHtml(label: String, name: String, dark: Boolean): String {
        return "<!DOCTYPE html><html data-theme=\"${if (dark) "dark" else "light"}\">" +
            "<head><meta charset=\"utf-8\">" +
            "<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">" +
            "<style>${pageStyleVars()}" +
            "body{margin:0;padding:32px;background:var(--bg);color:var(--muted);" +
            "font-family:-apple-system,Roboto,\"Noto Sans JP\",sans-serif}</style></head>" +
            "<body><p>${escapeHtml(label)} ${escapeHtml(name)}</p></body></html>"
    }

    private fun plainPage(text: String, name: String, dark: Boolean): String {
        return "<!DOCTYPE html><html data-theme=\"${if (dark) "dark" else "light"}\">" +
            "<head><meta charset=\"utf-8\">" +
            "<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">" +
            "<style>${pageStyleVars()}" +
            "body{margin:0;padding:16px;background:var(--bg);color:var(--fg);" +
            "font-family:-apple-system,Roboto,\"Noto Sans JP\",sans-serif}h1{font-size:1em;" +
            "color:var(--muted);margin:0 0 12px}pre{white-space:pre-wrap;word-break:break-word;" +
            "font-family:ui-monospace,Menlo,Consolas,monospace;font-size:12px;line-height:1.5}" +
            "code{background:var(--code-bg);border-radius:4px}</style>" +
            "</head><body><h1>${escapeHtml(name)}</h1><pre>${escapeHtml(text.take(200_000))}</pre>" +
            "</body></html>"
    }

    /**
     * Theme variables shared by every statically generated page (loading,
     * error, plain-text fallback) so they follow `data-theme` exactly like the
     * Rust-rendered Markdown pages do.
     */
    private fun pageStyleVars(): String =
        ":root{--bg:#ffffff;--fg:#1f2328;--muted:#59636e;--code-bg:#f6f8fa}" +
            "html[data-theme=\"dark\"]{--bg:#0d1117;--fg:#e6edf3;--muted:#9198a1;--code-bg:#151b23}"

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
     * APK's asset directory). Every other request gets an empty 403, and the
     * app has no INTERNET permission at all.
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
            if (pendingScroll > 0) {
                // Physical pixels, matching `WebView.scrollY` in
                // `saveActiveScroll` (no CSS/logical conversion).
                val target = pendingScroll
                view.post { view.scrollTo(0, target) }
            }
            pendingScroll = 0
            // The page is rendered with the current theme in its `data-theme`
            // attribute; only ask JS to switch when it actually differs.
            val tab = tabs.getOrNull(activeIndex)
            if (tab != null && tab.renderedDark != darkTheme) {
                applyThemeToPage()
            }
            if (pendingSearch.isNotEmpty()) {
                view.findAllAsync(pendingSearch)
            } else {
                view.clearMatches()
                searchCount.text = ""
            }
        }
    }

    private fun handleNavigation(uri: Uri): Boolean {
        val scheme = uri.scheme?.lowercase(Locale.ROOT) ?: return true
        // The only in-WebView navigation allowed is a same-document anchor on
        // the rendered page (`#slug`); everything else leaves the WebView.
        val sameDocumentAnchor = scheme == "https" &&
            ASSET_HOST.equals(uri.host, ignoreCase = true) &&
            uri.path == "/assets/" &&
            uri.query == null &&
            !uri.fragment.isNullOrEmpty()
        if (sameDocumentAnchor) {
            return false
        }
        if (scheme == "http" || scheme == "https" || scheme == "mailto") {
            try {
                startActivity(Intent(Intent.ACTION_VIEW, uri))
            } catch (_: ActivityNotFoundException) {
                Toast.makeText(this, "リンクを開けるアプリが見つかりません", Toast.LENGTH_SHORT).show()
            }
            return true
        }
        // javascript:, file:, content:, data:, intent:, blob:, ... are refused.
        return true
    }

    companion object {
        private const val ASSET_HOST = "appassets.androidplatform.net"
        private const val BASE_URL = "https://$ASSET_HOST/assets/"
        private const val MAX_FILE_BYTES = 4 * 1024 * 1024
        private const val MAX_CACHED_TAB_HTML = 3
    }
}

/**
 * Minimal clipboard bridge for the rendered pages. Only [copy] is exposed to
 * JavaScript; no file or network APIs are reachable from the WebView.
 */
class ClipboardBridge(private val context: Context) {
    @android.webkit.JavascriptInterface
    fun copy(text: String) {
        val manager = context.getSystemService(Context.CLIPBOARD_SERVICE) as android.content.ClipboardManager
        manager.setPrimaryClip(android.content.ClipData.newPlainText("qmdv", text))
        (context as? android.app.Activity)?.runOnUiThread {
            android.widget.Toast.makeText(context, "コピーしました", android.widget.Toast.LENGTH_SHORT).show()
        }
    }
}
