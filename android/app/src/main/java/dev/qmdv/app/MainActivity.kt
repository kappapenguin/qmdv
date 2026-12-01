package dev.qmdv.app

import android.content.ActivityNotFoundException
import android.content.Context
import android.content.Intent
import android.content.res.Configuration
import android.graphics.Color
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
import android.widget.EditText
import android.widget.HorizontalScrollView
import android.widget.LinearLayout
import android.widget.TextView
import android.widget.Toast
import androidx.activity.OnBackPressedCallback
import androidx.activity.result.contract.ActivityResultContracts
import androidx.appcompat.app.ActionBarDrawerToggle
import androidx.appcompat.app.AppCompatActivity
import androidx.appcompat.widget.Toolbar
import androidx.core.content.ContextCompat
import androidx.core.view.GravityCompat
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat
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
    private lateinit var treeList: RecyclerView
    private lateinit var outlineList: RecyclerView
    private lateinit var drawerHint: TextView
    private lateinit var treeAdapter: TreeAdapter
    private lateinit var outlineAdapter: OutlineAdapter

    private val tabs = mutableListOf<DocTab>()
    private var activeIndex = -1
    private var nextTabId = 1L
    private var darkTheme = false
    private var manualTheme = false
    private var pendingScroll = 0
    private var pendingSearch = ""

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
            .addPathHandler("/res/", WebViewAssetLoader.ResourcesPathHandler(this))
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
        treeList = findViewById(R.id.treeList)
        outlineList = findViewById(R.id.outlineList)
        drawerHint = findViewById(R.id.drawerHint)

        darkTheme = isSystemDark()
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
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        handleIntent(intent)
        refreshUi()
    }

    override fun onPause() {
        saveActiveScroll()
        super.onPause()
    }

    override fun onDestroy() {
        renderExecutor.shutdownNow()
        ioExecutor.shutdownNow()
        mainHandler.removeCallbacksAndMessages(null)
        webView.stopLoading()
        webView.destroy()
        super.onDestroy()
    }

    override fun onConfigurationChanged(newConfig: Configuration) {
        super.onConfigurationChanged(newConfig)
        if (!manualTheme) {
            darkTheme = (newConfig.uiMode and Configuration.UI_MODE_NIGHT_MASK) ==
                Configuration.UI_MODE_NIGHT_YES
            applyThemeToPage()
        }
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
                val version = if (NativeBridge.available) {
                    NativeBridge.version()
                } else {
                    "native library unavailable"
                }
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
            textZoom = 100
        }
        webView.setBackgroundColor(pageBackground())
        webView.isLongClickable = true
        webView.isFocusable = true
        webView.webViewClient = QmdvWebViewClient()
        webView.setFindListener(WebView.FindListener { activeMatch, total, _ ->
            searchCount.text = when {
                total <= 0 -> "0件"
                else -> "${activeMatch.coerceAtLeast(1)}/$total"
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
                (event != null && event.keyCode == KeyEvent.KEYCODE_ENTER)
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

    private fun setupDrawer() {
        treeAdapter = TreeAdapter { row ->
            if (row.isDirectory) {
                toggleTree(row.key)
            } else {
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
        setDrawerMode(DrawerMode.TREE)
    }

    private fun setupBackNavigation() {
        onBackPressedDispatcher.addCallback(this, object : OnBackPressedCallback(true) {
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
        })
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
            html = placeholderHtml("読み込み中…", "welcome.md", darkTheme),
            toc = emptyList(),
            scrollY = 0,
            searchQuery = "",
            renderToken = 0
        )
        tabs.add(tab)
        activeIndex = 0
        showTab(tab)
        renderTab(tab)
    }

    private fun openUri(uri: Uri) {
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
            html = placeholderHtml("読み込み中…", name, darkTheme),
            toc = emptyList(),
            scrollY = 0,
            searchQuery = "",
            renderToken = 0
        )
        tabs.add(tab)
        activeIndex = tabs.lastIndex
        rebuildTabBar()
        supportActionBar?.title = name
        showTab(tab)
        updateOutline()
        renderTab(tab)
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

    private fun rebuildTabBar() {
        tabBar.removeAllViews()
        val activeColor = ContextCompat.getColor(this, R.color.qmdv_tab_active)
        tabs.forEachIndexed { index, tab ->
            val tabView = LinearLayout(this).apply {
                orientation = LinearLayout.HORIZONTAL
                gravity = Gravity.CENTER_VERTICAL
                setPadding(dp(this@MainActivity, 12), 0, dp(this@MainActivity, 4), 0)
                setBackgroundColor(if (index == activeIndex) activeColor else Color.TRANSPARENT)
                layoutParams = LinearLayout.LayoutParams(
                    ViewGroup.LayoutParams.WRAP_CONTENT,
                    ViewGroup.LayoutParams.MATCH_PARENT
                ).apply { marginEnd = dp(this@MainActivity, 2) }
                isClickable = true
                setOnClickListener { selectTab(index) }
            }
            val title = TextView(this).apply {
                text = tab.name
                maxWidth = dp(this@MainActivity, 180)
                isSingleLine = true
                ellipsize = TextUtils.TruncateAt.END
                setTextColor(Color.WHITE)
                textSize = 13f
            }
            val close = TextView(this).apply {
                text = "✕"
                setPadding(
                    dp(this@MainActivity, 8),
                    dp(this@MainActivity, 4),
                    dp(this@MainActivity, 8),
                    dp(this@MainActivity, 4)
                )
                setTextColor(Color.WHITE)
                textSize = 12f
                isClickable = true
                setOnClickListener { closeTab(index) }
            }
            tabView.addView(title)
            tabView.addView(close)
            tabBar.addView(tabView)
        }
        val add = TextView(this).apply {
            text = "＋"
            gravity = Gravity.CENTER
            setPadding(
                dp(this@MainActivity, 12),
                0,
                dp(this@MainActivity, 12),
                0
            )
            setTextColor(Color.WHITE)
            textSize = 20f
            isClickable = true
            setOnClickListener { openDocumentLauncher.launch(arrayOf("*/*")) }
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT,
                ViewGroup.LayoutParams.MATCH_PARENT
            )
        }
        tabBar.addView(add)
        tabScroll.post { tabScroll.fullScroll(View.FOCUS_RIGHT) }
    }

    private fun showTab(tab: DocTab) {
        if (tab.html.isEmpty()) {
            tab.html = placeholderHtml("読み込み中…", tab.name, darkTheme)
        }
        pendingScroll = tab.scrollY
        pendingSearch = tab.searchQuery
        webView.loadDataWithBaseURL(BASE_URL, tab.html, "text/html", "utf-8", null)
        if (tab.searchQuery.isNotEmpty()) {
            searchInput.setText(tab.searchQuery)
        }
    }

    private fun saveActiveScroll() {
        tabs.getOrNull(activeIndex)?.let { tab ->
            tab.scrollY = webView.scrollY.coerceAtLeast(0)
        }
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
                    if (isMarkdownName(name)) {
                        val json = if (NativeBridge.available) {
                            runCatching { NativeBridge.renderMarkdownJson(text, dark) }.getOrDefault("")
                        } else {
                            ""
                        }
                        val rendered = if (json.isNotEmpty()) {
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
                        html = if (NativeBridge.available) {
                            runCatching { NativeBridge.renderCodeHtml(text, name, dark) }
                                .getOrDefault("")
                        } else {
                            ""
                        }
                        if (html.isEmpty()) {
                            html = plainPage(text, name, dark)
                        }
                    }
                }
            } catch (error: Throwable) {
                html = messagePage("表示できませんでした", error.message ?: name, dark)
            }
            runOnUiThread {
                if (tab.renderToken != token || tabs.none { it.id == tab.id }) {
                    return@runOnUiThread
                }
                tab.html = html
                tab.toc = toc
                if (tabs.getOrNull(activeIndex)?.id == tab.id) {
                    pendingScroll = 0
                    pendingSearch = tab.searchQuery
                    webView.loadDataWithBaseURL(BASE_URL, html, "text/html", "utf-8", null)
                    if (tab.searchQuery.isNotEmpty()) {
                        searchInput.setText(tab.searchQuery)
                    }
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
                throw IllegalStateException("ファイルが大きすぎます（最大 32MB）")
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
        applyThemeToPage()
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
        val tab = tabs.getOrNull(activeIndex)
        pendingSearch = tab?.searchQuery.orEmpty()
        searchInput.setText(pendingSearch)
        searchInput.setSelection(searchInput.text.length)
        searchInput.requestFocus()
        showKeyboard(searchInput)
    }

    private fun closeSearch() {
        searchDebounce?.let { mainHandler.removeCallbacks(it) }
        searchBar.visibility = View.GONE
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
            runOnUiThread { treeAdapter.submit(rows) }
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
        children.sortWith(
            compareByDescending<DocumentFile> { it.isDirectory }
                .thenBy { (it.name ?: "").lowercase() }
        )
        for (child in children) {
            if (out.size > 4000) {
                return
            }
            val key = child.uri.toString()
            val isDirectory = child.isDirectory
            val isExpanded = expanded.contains(key)
            out.add(
                TreeRow(
                    uri = child.uri,
                    name = child.name ?: "(無名)",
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
            val uri = intent.data
            if (uri != null) {
                persistRead(uri)
                openUri(uri)
            }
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
        if (uri.scheme == "file") {
            return uri.lastPathSegment
        }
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
        val extension = name.substringAfterLast('.', "").lowercase()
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
        val colors = pageColors(dark)
        return "<!DOCTYPE html><html data-theme=\"${if (dark) "dark" else "light"}\">" +
            "<head><meta charset=\"utf-8\">" +
            "<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">" +
            "<style>body{margin:0;padding:24px;background:${colors.first};color:${colors.second};" +
            "font-family:-apple-system,Roboto,\"Noto Sans JP\",sans-serif;line-height:1.6}" +
            "h1{font-size:1.2em;margin:0 0 12px}p{color:${colors.third};margin:0}</style></head>" +
            "<body><h1>${escapeHtml(title)}</h1><p>${escapeHtml(body)}</p></body></html>"
    }

    private fun placeholderHtml(label: String, name: String, dark: Boolean): String {
        val colors = pageColors(dark)
        return "<!DOCTYPE html><html data-theme=\"${if (dark) "dark" else "light"}\">" +
            "<head><meta charset=\"utf-8\">" +
            "<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">" +
            "<style>body{margin:0;padding:32px;background:${colors.first};color:${colors.third};" +
            "font-family:-apple-system,Roboto,\"Noto Sans JP\",sans-serif}</style></head>" +
            "<body><p>${escapeHtml(label)} ${escapeHtml(name)}</p></body></html>"
    }

    private fun plainPage(text: String, name: String, dark: Boolean): String {
        val colors = pageColors(dark)
        return "<!DOCTYPE html><html data-theme=\"${if (dark) "dark" else "light"}\">" +
            "<head><meta charset=\"utf-8\">" +
            "<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">" +
            "<style>body{margin:0;padding:16px;background:${colors.first};color:${colors.second};" +
            "font-family:-apple-system,Roboto,\"Noto Sans JP\",sans-serif}h1{font-size:1em;" +
            "color:${colors.third};margin:0 0 12px}pre{white-space:pre-wrap;word-break:break-word;" +
            "font-family:ui-monospace,Menlo,Consolas,monospace;font-size:12px;line-height:1.5}</style>" +
            "</head><body><h1>${escapeHtml(name)}</h1><pre>${escapeHtml(text.take(200_000))}</pre>" +
            "</body></html>"
    }

    private fun pageColors(dark: Boolean): Triple<String, String, String> =
        if (dark) {
            Triple("#0d1117", "#e6edf3", "#9198a1")
        } else {
            Triple("#ffffff", "#1f2328", "#59636e")
        }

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
                view.evaluateJavascript("window.scrollTo(0, $pendingScroll)", null)
            }
            pendingScroll = 0
            applyThemeToPage()
            if (pendingSearch.isNotEmpty()) {
                view.findAllAsync(pendingSearch)
            } else {
                view.clearMatches()
                searchCount.text = ""
            }
        }
    }

    private fun handleNavigation(uri: Uri): Boolean {
        val scheme = uri.scheme?.lowercase() ?: return true
        if (scheme == "https" && ASSET_HOST.equals(uri.host, ignoreCase = true)) {
            // In-document `#slug` navigation and the loaded page itself.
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
        private const val MAX_FILE_BYTES = 32 * 1024 * 1024
    }
}
