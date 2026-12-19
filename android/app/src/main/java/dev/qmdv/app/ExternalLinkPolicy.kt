package dev.qmdv.app

import android.content.ActivityNotFoundException
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.FileUriExposedException
import java.util.Locale

/**
 * External link validation and launching policy for the document WebView.
 * Blocks dangerous schemes, control characters, and protocol-relative URLs.
 */
internal object ExternalLinkPolicy {
    private val BLOCKED_EXTERNAL_SCHEMES = setOf(
        "javascript", "vbscript", "data", "blob", "about", "srcdoc", "intent", "content"
    )
    private val RFC3986_SCHEME = Regex("^[a-z][a-z0-9+.-]*$")

    fun isAllowedExternalScheme(uriString: String): Boolean {
        if (uriString.any { it.code < 0x20 || it.code in 0x7f..0x9f }) {
            return false
        }
        val trimmed = uriString.trimStart()
        if (trimmed.isEmpty() || trimmed.startsWith("//") || trimmed.startsWith("\\\\")) {
            return false
        }
        val colon = trimmed.indexOf(':')
        if (colon <= 0) {
            return false
        }
        val scheme = trimmed.substring(0, colon).lowercase(Locale.ROOT)
        if (!RFC3986_SCHEME.matches(scheme)) {
            return false
        }
        return scheme !in BLOCKED_EXTERNAL_SCHEMES
    }

    /**
     * The only in-WebView navigation allowed is a same-document anchor on the
     * rendered page (`#slug`); the load token lives in the query string, so a
     * same-document anchor may legitimately carry it too.
     */
    fun isSameDocumentAnchor(uri: Uri, assetHost: String): Boolean {
        val scheme = uri.scheme?.lowercase(Locale.ROOT) ?: return false
        return scheme == "https" &&
            assetHost.equals(uri.host, ignoreCase = true) &&
            uri.path == "/assets/" &&
            !uri.fragment.isNullOrEmpty()
    }

    fun launchExternalUri(context: Context, uri: Uri, onError: (Int) -> Unit) {
        try {
            context.startActivity(Intent(Intent.ACTION_VIEW, uri))
        } catch (_: FileUriExposedException) {
            onError(R.string.link_file_uri_blocked)
        } catch (_: ActivityNotFoundException) {
            onError(R.string.link_no_app)
        } catch (_: SecurityException) {
            onError(R.string.link_cannot_open)
        }
    }
}
