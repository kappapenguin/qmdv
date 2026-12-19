package dev.qmdv.app

import android.content.SharedPreferences

/**
 * Stable crash-guard key for [tab]: the document URI for SAF tabs, or
 * `asset:<name>` for built-in asset tabs (e.g. `asset:welcome.md`) that have no
 * URI. Returns `null` when the tab has neither.
 */
internal fun crashGuardKey(tab: DocTab): String? =
    tab.uri?.toString() ?: tab.assetName?.takeIf { it.isNotBlank() }?.let { "asset:$it" }

/**
 * Bounded guard against a WebView renderer crash loop.
 *
 * A page that reliably OOMs or crashes the renderer (for example an enormous
 * DOM) would otherwise be restored and auto-rendered again on every
 * `Activity.recreate()`. On `onRenderProcessGone` the active tab's
 * [crashGuardKey] is recorded here; every recreated Activity keeps showing a
 * safe error page for that tab instead of blindly reloading the crashing
 * content. The guard is non-destructive across recreations and never expires
 * on a timer while the crashed tab is still in the session. It is cleared only
 * by an explicit user reload, committing the close of the guarded tab, clearing
 * caches, or a successful render of another healthy file.
 */
internal class RenderCrashGuard(private val prefs: SharedPreferences) {

    /** Remember that [uri] crashed the renderer so the next launch guards it. */
    fun mark(uri: String?) {
        if (uri.isNullOrBlank()) {
            return
        }
        prefs.edit().putString(KEY_URI, uri).apply()
    }

    /**
     * Return the URI that must NOT be auto-rendered after a recreate, without
     * consuming it. The entry stays guarded until explicitly cleared.
     */
    fun guardedKey(): String? =
        prefs.getString(KEY_URI, null)?.takeIf { it.isNotBlank() }

    /** Whether [key] is currently guarded (non-destructive across recreations). */
    fun isGuarded(key: String?): Boolean {
        if (key.isNullOrBlank()) {
            return false
        }
        return guardedKey() == key
    }

    /** Drop the guard when it belongs to [key] (explicit reload / committed close). */
    fun clearIf(key: String?) {
        if (key.isNullOrBlank()) {
            return
        }
        if (guardedKey() == key) {
            clear()
        }
    }

    /** Drop the guard unless it belongs to [key] (opening another file). */
    fun clearUnless(key: String?) {
        if (guardedKey() != key) {
            clear()
        }
    }

    /** Drop any pending guard (e.g. after the user explicitly reloads). */
    fun clear() {
        prefs.edit().remove(KEY_URI).remove(KEY_AT_MS).apply()
    }

    companion object {
        const val KEY_URI = "render_crash_guard_uri"

        /** Legacy timestamp key from the removed 60s TTL; still cleared on reset. */
        const val KEY_AT_MS = "render_crash_guard_at_ms"
    }
}
