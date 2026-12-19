package dev.qmdv.app

import android.content.SharedPreferences
import androidx.appcompat.app.AppCompatDelegate

internal data class ViewerSettingsState(
    val themeMode: ThemeMode,
    val textZoomPercent: Int,
    val tabWidth: Int,
    val wordWrap: Boolean,
    val pageWidth: String,
    val hardBreaks: Boolean,
    val keepScreenOn: Boolean,
    val chapterBadge: Boolean,
    val hideBarsOnScroll: Boolean,
    val showHiddenFiles: Boolean,
    val loadRemoteImages: Boolean
)

/**
 * Persistence, defaults, normalization, and legacy migration for
 * `qmdv_settings` SharedPreferences.
 */
internal object ViewerSettingsStore {
    const val PREFS_NAME = "qmdv_settings"
    const val PAGE_WIDTH_AUTO = "auto"
    const val PAGE_WIDTH_READABLE = "readable"
    const val PAGE_WIDTH_FIXED = "fixed"
    const val MIN_TEXT_ZOOM = 80
    const val MAX_TEXT_ZOOM = 200
    const val DEFAULT_TEXT_ZOOM = 100

    private const val KEY_THEME_MODE = "theme_mode"
    private const val KEY_LEGACY_THEME = "theme"
    private const val KEY_TEXT_ZOOM = "text_zoom"
    private const val KEY_TAB_WIDTH = "tab_width"
    private const val KEY_WORD_WRAP = "word_wrap"
    private const val KEY_PAGE_WIDTH = "page_width"
    private const val KEY_HARD_BREAKS = "hard_breaks"
    private const val KEY_KEEP_SCREEN_ON = "keep_screen_on"
    private const val KEY_CHAPTER_BADGE = "chapter_badge"
    private const val KEY_HIDE_BARS_ON_SCROLL = "hide_bars_on_scroll"
    private const val KEY_SHOW_HIDDEN_FILES = "show_hidden_files"
    private const val KEY_LOAD_REMOTE_IMAGES = "load_remote_images"

    fun sanitizePresetTabWidth(width: Int): Int = when (width) {
        2, 4, 8 -> width
        else -> NativeBridge.DEFAULT_TAB_WIDTH
    }

    fun normalizePageWidth(value: String?): String = when (value) {
        PAGE_WIDTH_AUTO -> PAGE_WIDTH_AUTO
        PAGE_WIDTH_READABLE -> PAGE_WIDTH_READABLE
        PAGE_WIDTH_FIXED -> PAGE_WIDTH_FIXED
        else -> PAGE_WIDTH_AUTO
    }

    fun normalizeTextZoom(percent: Int): Int = percent.coerceIn(MIN_TEXT_ZOOM, MAX_TEXT_ZOOM)

    fun loadThemeMode(preferences: SharedPreferences): ThemeMode {
        val saved = preferences.getString(KEY_THEME_MODE, null)
        if (saved != null) {
            return ThemeMode.fromKey(saved)
        }
        // Migrate the old two-way "theme" preference.
        return when (preferences.getString(KEY_LEGACY_THEME, "system")) {
            "light" -> ThemeMode.LIGHT
            "dark" -> ThemeMode.DARK
            else -> ThemeMode.SYSTEM
        }
    }

    fun load(preferences: SharedPreferences): ViewerSettingsState = ViewerSettingsState(
        themeMode = loadThemeMode(preferences),
        textZoomPercent = normalizeTextZoom(preferences.getInt(KEY_TEXT_ZOOM, DEFAULT_TEXT_ZOOM)),
        tabWidth = sanitizePresetTabWidth(
            preferences.getInt(KEY_TAB_WIDTH, NativeBridge.DEFAULT_TAB_WIDTH)
        ),
        wordWrap = preferences.getBoolean(KEY_WORD_WRAP, false),
        pageWidth = normalizePageWidth(preferences.getString(KEY_PAGE_WIDTH, PAGE_WIDTH_AUTO)),
        hardBreaks = preferences.getBoolean(KEY_HARD_BREAKS, false),
        keepScreenOn = preferences.getBoolean(KEY_KEEP_SCREEN_ON, false),
        chapterBadge = preferences.getBoolean(KEY_CHAPTER_BADGE, true),
        hideBarsOnScroll = preferences.getBoolean(KEY_HIDE_BARS_ON_SCROLL, true),
        showHiddenFiles = preferences.getBoolean(KEY_SHOW_HIDDEN_FILES, true),
        loadRemoteImages = preferences.getBoolean(KEY_LOAD_REMOTE_IMAGES, true)
    )

    fun nightModeFor(mode: ThemeMode): Int = when (mode) {
        ThemeMode.LIGHT -> AppCompatDelegate.MODE_NIGHT_NO
        ThemeMode.DARK, ThemeMode.AMOLED -> AppCompatDelegate.MODE_NIGHT_YES
        ThemeMode.SYSTEM -> AppCompatDelegate.MODE_NIGHT_FOLLOW_SYSTEM
    }

    fun jsThemeName(mode: ThemeMode, darkTheme: Boolean): String = when {
        mode == ThemeMode.AMOLED -> "amoled"
        darkTheme -> "dark"
        else -> "light"
    }

    fun saveThemeMode(preferences: SharedPreferences, mode: ThemeMode) {
        preferences.edit()
            .putString(KEY_THEME_MODE, mode.key)
            .remove(KEY_LEGACY_THEME)
            .apply()
    }

    fun saveTextZoom(preferences: SharedPreferences, percent: Int) {
        preferences.edit().putInt(KEY_TEXT_ZOOM, normalizeTextZoom(percent)).apply()
    }

    fun saveTabWidth(preferences: SharedPreferences, width: Int) {
        preferences.edit().putInt(KEY_TAB_WIDTH, sanitizePresetTabWidth(width)).apply()
    }

    fun saveWordWrap(preferences: SharedPreferences, enabled: Boolean) {
        preferences.edit().putBoolean(KEY_WORD_WRAP, enabled).apply()
    }

    fun savePageWidth(preferences: SharedPreferences, mode: String) {
        preferences.edit().putString(KEY_PAGE_WIDTH, normalizePageWidth(mode)).apply()
    }

    fun saveHardBreaks(preferences: SharedPreferences, enabled: Boolean) {
        preferences.edit().putBoolean(KEY_HARD_BREAKS, enabled).apply()
    }

    fun saveKeepScreenOn(preferences: SharedPreferences, enabled: Boolean) {
        preferences.edit().putBoolean(KEY_KEEP_SCREEN_ON, enabled).apply()
    }

    fun saveChapterBadge(preferences: SharedPreferences, enabled: Boolean) {
        preferences.edit().putBoolean(KEY_CHAPTER_BADGE, enabled).apply()
    }

    fun saveHideBarsOnScroll(preferences: SharedPreferences, enabled: Boolean) {
        preferences.edit().putBoolean(KEY_HIDE_BARS_ON_SCROLL, enabled).apply()
    }

    fun saveShowHiddenFiles(preferences: SharedPreferences, enabled: Boolean) {
        preferences.edit().putBoolean(KEY_SHOW_HIDDEN_FILES, enabled).apply()
    }

    fun saveLoadRemoteImages(preferences: SharedPreferences, enabled: Boolean) {
        preferences.edit().putBoolean(KEY_LOAD_REMOTE_IMAGES, enabled).apply()
    }
}
