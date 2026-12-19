package dev.qmdv.app

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import java.io.ByteArrayInputStream
import java.io.IOException
import java.io.InputStream
import java.net.HttpURLConnection
import java.net.InetAddress
import java.net.Socket
import java.net.URL
import java.security.Principal
import java.security.cert.Certificate
import java.util.Locale
import javax.net.ssl.HostnameVerifier
import javax.net.ssl.HttpsURLConnection
import javax.net.ssl.SSLSession
import javax.net.ssl.SSLSocketFactory

/** Remote Markdown image validation, SSRF guards, fetcher, store and cache. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34])
class RemoteImageSupportTest {

    // ------------------------------------------------------------------
    // URL scheme validation
    // ------------------------------------------------------------------

    @Test
    fun validateRemoteImageUrlAllowsOnlyHttpAndHttps() {
        assertEquals(
            "https://example.com/a.png",
            validateRemoteImageUrl("https://example.com/a.png")
        )
        assertEquals(
            "http://example.com/a.png?x=1#frag",
            validateRemoteImageUrl("http://example.com/a.png?x=1#frag")
        )
        assertEquals(
            "HTTPS://Example.COM/Pic.PNG",
            validateRemoteImageUrl("HTTPS://Example.COM/Pic.PNG")
        )
        assertEquals(
            "https://[2001:4860:4860::8888]/a.png",
            validateRemoteImageUrl("https://[2001:4860:4860::8888]/a.png")
        )
        for (bad in listOf(
            "",
            "javascript:alert(1)",
            "data:image/png;base64,AAAA",
            "file:///C:/pic.png",
            "ftp://example.com/a.png",
            "content://qmdv/doc/a.png",
            "assets/a.png",
            "/absolute/a.png",
            "//example.com/a.png",
            "\\\\server\\share\\a.png",
            "https://",
            "http://",
            "http:///path.png",
            "https://user:pass@example.com/a.png",
            "https://example.com\\evil/a.png",
            "https://example.com/a b.png",
            "https://example.com/a\nb.png",
            "https://appassets.androidplatform.net/local-media/m1",
            "http://appassets.androidplatform.net/remote-media/r1",
            "https://" + "a".repeat(MAX_REMOTE_IMAGE_URL_LENGTH) + ".png"
        )) {
            assertNull("must reject: $bad", validateRemoteImageUrl(bad))
        }
    }

    // ------------------------------------------------------------------
    // SSRF IP classification
    // ------------------------------------------------------------------

    @Test
    fun privateLoopbackLinkLocalUlaMulticastAndCgnatAddressesAreBlocked() {
        val blocked = listOf(
            "127.0.0.1",
            "127.1.2.3",
            "10.0.0.1",
            "10.255.255.255",
            "172.16.0.1",
            "172.31.255.254",
            "192.168.0.1",
            "192.168.255.254",
            "169.254.169.254",
            "0.0.0.0",
            "0.1.2.3",
            "100.64.0.1",
            "100.127.255.254",
            "224.0.0.1",
            "239.255.255.250",
            "255.255.255.255",
            "::1",
            "::",
            "fc00::1",
            "fd12:3456:789a::1",
            "fe80::1",
            "febf::1",
            "fec0::1",
            "ff02::1",
            "::ffff:127.0.0.1",
            "::ffff:10.0.0.5",
            "::ffff:169.254.169.254",
            "64:ff9b::7f00:1",
            "::1.2.3.4",
            "::7f00:1",
            "2002:7f00:1::1",
            "2002:5db8:d822::1",
            "2001:0000:4136:e378::1",
            "192.0.0.1",
            "198.18.0.1",
            "198.19.255.254",
            "192.0.2.1",
            "198.51.100.1",
            "203.0.113.1"
        )
        for (literal in blocked) {
            val address = InetAddress.getByName(literal)
            assertTrue(
                "$literal must be blocked",
                isBlockedRemoteAddress(address)
            )
            assertFalse("$literal must not be public", isPublicRemoteAddress(address))
        }
    }

    @Test
    fun publicAddressesAreAccepted() {
        val allowed = listOf(
            "8.8.8.8",
            "1.1.1.1",
            "93.184.216.34",
            "100.128.0.1",
            "172.32.0.1",
            "192.0.1.1",
            "192.169.0.1",
            "198.20.0.1",
            "2606:4700:4700::1111",
            "2001:4860:4860::8888"
        )
        for (literal in allowed) {
            val address = InetAddress.getByName(literal)
            assertFalse("$literal must be allowed", isBlockedRemoteAddress(address))
            assertTrue("$literal must be public", isPublicRemoteAddress(address))
        }
    }

    @Test
    fun resolvePublicRemoteAddressesRejectsAnyPrivateAnswer() {
        val public = InetAddress.getByName("93.184.216.34")
        val private = InetAddress.getByName("10.0.0.7")
        try {
            resolvePublicRemoteAddresses("evil.example") { listOf(public, private) }
            fail("mixed public/private DNS answer must be rejected")
        } catch (expected: IOException) {
            // expected
        }
        try {
            resolvePublicRemoteAddresses("empty.example") { emptyList() }
            fail("empty DNS answer must be rejected")
        } catch (expected: IOException) {
            // expected
        }
        val ok = resolvePublicRemoteAddresses("example.com") { listOf(public) }
        assertEquals(listOf(public), ok)
    }

    // ------------------------------------------------------------------
    // Fetcher limits
    // ------------------------------------------------------------------

    @Test
    fun fetcherRejectsBlockedHostBeforeOpeningAConnection() {
        var connected = false
        val fetcher = RemoteImageFetcher(
            dnsResolver = { listOf(InetAddress.getByName("127.0.0.1")) },
            connectionFactory = {
                connected = true
                fail("blocked host must never open a connection")
                throw AssertionError("unreachable")
            }
        )
        try {
            fetcher.fetch("https://evil.example/image.png")
            fail("private host must be rejected")
        } catch (expected: IOException) {
            // expected
        }
        assertFalse("connectionFactory must not run for blocked hosts", connected)
    }

    @Test
    fun fetcherFollowsRedirectsOnlyToPublicHostsAndEnforcesHopLimit() {
        val public = InetAddress.getByName("93.184.216.34")
        val loopback = InetAddress.getByName("127.0.0.1")
        var connections = 0
        val fetcher = RemoteImageFetcher(
            dnsResolver = { host ->
                if (host == "127.0.0.1") listOf(loopback) else listOf(public)
            },
            connectionFactory = { url ->
                connections++
                if (url.host == "127.0.0.1") {
                    fail("redirect to loopback must be blocked before connecting")
                }
                FakeHttpURLConnection(
                    url,
                    code = 302,
                    headers = mapOf("location" to "http://127.0.0.1/secret.png")
                )
            }
        )
        try {
            fetcher.fetch("https://example.com/start.png")
            fail("redirect to private IP must be rejected")
        } catch (expected: IOException) {
            // expected
        }
        assertEquals("redirect hop to loopback must not connect", 1, connections)

        var redirectConnections = 0
        val loopFetcher = RemoteImageFetcher(
            dnsResolver = { listOf(public) },
            connectionFactory = { url ->
                redirectConnections++
                FakeHttpURLConnection(
                    url,
                    code = 301,
                    headers = mapOf("location" to "https://example.com/loop.png")
                )
            }
        )
        try {
            loopFetcher.fetch("https://example.com/loop.png")
            fail("endless redirects must be rejected")
        } catch (expected: IOException) {
            // expected
        }
        assertEquals(MAX_REDIRECTS + 1, redirectConnections)
    }

    @Test
    fun fetcherAcceptsValidImageAndRejectsNonImageOrPixelBomb() {
        val public = InetAddress.getByName("93.184.216.34")
        val png = pngBytes(10, 12)
        val okFetcher = RemoteImageFetcher(
            dnsResolver = { listOf(public) },
            connectionFactory = { FakeHttpURLConnection(it, 200, body = png) }
        )
        val image = okFetcher.fetch("https://example.com/pic.png")
        assertEquals("image/png", image.mimeType)
        assertEquals(png.size, image.bytes.size)

        val htmlFetcher = RemoteImageFetcher(
            dnsResolver = { listOf(public) },
            connectionFactory = {
                FakeHttpURLConnection(
                    it,
                    200,
                    body = "<html><body>not an image</body></html>".toByteArray()
                )
            }
        )
        try {
            htmlFetcher.fetch("https://example.com/fake.png")
            fail("HTML response must be rejected")
        } catch (expected: IOException) {
            // expected
        }

        val bombFetcher = RemoteImageFetcher(
            dnsResolver = { listOf(public) },
            connectionFactory = {
                FakeHttpURLConnection(it, 200, body = pngBytes(20_000, 10))
            }
        )
        try {
            bombFetcher.fetch("https://example.com/bomb.png")
            fail("oversized edge must be rejected")
        } catch (expected: IOException) {
            // expected
        }

        val manyPixelsFetcher = RemoteImageFetcher(
            dnsResolver = { listOf(public) },
            connectionFactory = {
                FakeHttpURLConnection(it, 200, body = pngBytes(5000, 4000))
            }
        )
        try {
            manyPixelsFetcher.fetch("https://example.com/pixels.png")
            fail("pixel count above MAX_IMAGE_PIXELS must be rejected")
        } catch (expected: IOException) {
            // expected
        }
    }

    @Test
    fun decodeSniffsFormatsAndSanitizesSvg() {
        assertEquals("image/png", detectRemoteImageFormat(pngBytes(1, 1)))
        assertNull(detectRemoteImageFormat("plain text".toByteArray()))

        val svg = (
            "<svg xmlns=\"http://www.w3.org/2000/svg\" onload=\"alert(1)\" width=\"20\" height=\"10\">" +
                "<script>fetch('https://evil.example')</script>" +
                "<script src=\"https://evil.example/x.js\"/>" +
                "<use href=\"#local\"/>" +
                "<image href=\"https://evil.example/track.png\"/>" +
                "</svg>"
            ).toByteArray()
        val decoded = decodeRemoteImage(svg)
        assertEquals("image/svg+xml", decoded.mimeType)
        val text = String(decoded.bytes, Charsets.UTF_8)
        assertFalse(text.contains("<script"))
        assertFalse(text.contains("onload"))
        assertFalse(text.contains("evil.example"))
        assertTrue(text.contains("href=\"#local\""))

        try {
            decodeRemoteImage("<html><body><svg></svg></body></html>".toByteArray())
            fail("HTML embedding SVG must be rejected as non-SVG")
        } catch (expected: IOException) {
            // expected
        }
    }

    @Test
    fun sniffImageMimeRecognisesExtendedFormatsAndRejectsNonImages() {
        assertEquals(
            "image/bmp",
            sniffImageMime(byteArrayOf('B'.code.toByte(), 'M'.code.toByte(), 0, 0))
        )
        assertEquals(
            "image/x-icon",
            sniffImageMime(byteArrayOf(0, 0, 1, 0, 1, 0))
        )
        assertEquals(
            "image/tiff",
            sniffImageMime(
                byteArrayOf('I'.code.toByte(), 'I'.code.toByte(), 42, 0, 8, 0, 0, 0)
            )
        )
        assertEquals(
            "image/tiff",
            sniffImageMime(
                byteArrayOf('M'.code.toByte(), 'M'.code.toByte(), 0, 42, 0, 0, 0, 8)
            )
        )
        assertEquals("image/avif", sniffImageMime(ftyp("avif")))
        assertEquals("image/avif", sniffImageMime(ftyp("avis")))
        for (brand in listOf("heic", "heix", "hevc", "mif1", "msf1")) {
            assertEquals("image/heic", sniffImageMime(ftyp(brand)))
        }
        assertNull(sniffImageMime(ftyp("mp42")))
        // Invalid or out-of-range ftyp box sizes must not scan the whole buffer.
        assertNull(sniffImageMime(ftypWithSize("avif", declaredSize = 0, totalSize = 64)))
        assertNull(sniffImageMime(ftypWithSize("avif", declaredSize = 12, totalSize = 64)))
        assertNull(sniffImageMime(ftypWithSize("avif", declaredSize = -1, totalSize = 64)))
        assertNull(sniffImageMime(ftypWithSize("avif", declaredSize = 128, totalSize = 64)))
        // Brand bytes beyond the 256-byte cap are ignored.
        val oversizedFtyp = ByteArray(512)
        writeInt(oversizedFtyp, 0, oversizedFtyp.size)
        "ftypmp42".toByteArray(Charsets.ISO_8859_1).copyInto(oversizedFtyp, 4)
        "avif".toByteArray(Charsets.ISO_8859_1).copyInto(oversizedFtyp, 300)
        assertNull(sniffImageMime(oversizedFtyp))
        // Compatibility alias used by earlier tests/callers.
        assertEquals(
            "image/bmp",
            detectRemoteImageFormat(byteArrayOf('B'.code.toByte(), 'M'.code.toByte()))
        )
        for (bad in listOf(
            "<html><body>not an image</body></html>",
            "<!DOCTYPE html><html></html>",
            "<script>alert(1)</script>",
            "plain text",
            "GIF8",
            ""
        )) {
            assertNull("must reject '$bad'", sniffImageMime(bad.toByteArray()))
        }
        // Newly sniffed formats decode without requiring a header-only size
        // parser (the platform transcoder enforces decoded pixel limits).
        assertEquals("image/tiff", decodeRemoteImage(
            byteArrayOf('I'.code.toByte(), 'I'.code.toByte(), 42, 0, 8, 0, 0, 0)
        ).mimeType)
        assertEquals("image/heic", decodeRemoteImage(ftyp("heic")).mimeType)
    }

    // ------------------------------------------------------------------
    // Bounded stores / caches
    // ------------------------------------------------------------------

    @Test
    fun remoteMediaStoreUsesOpaqueTokensDeduplicatesAndStaysBounded() {
        val store = RemoteMediaStore(maxEntries = 2)
        val tokenA = store.register("https://example.com/a.png")
        val tokenB = store.register("http://example.com/b.png")
        assertNotNull(tokenA)
        assertNotNull(tokenB)
        assertTrue(tokenA!!.startsWith("r"))
        assertEquals(
            "same URL reuses its token",
            tokenA,
            store.register("https://example.com/a.png")
        )
        assertNull("unsafe URL gets no token", store.register("javascript:alert(1)"))
        assertEquals(2, store.size())

        val tokenC = store.register("https://example.com/c.png")
        assertNotNull(tokenC)
        assertNull("least recently used token evicted", store.get(tokenB!!))
        assertNotNull(store.get(tokenA!!))
        assertNotNull(store.get(tokenC!!))

        // Pinning keeps tokens across churn.
        store.setPinned(setOf(tokenA))
        store.register("https://example.com/d.png")
        assertNotNull("pinned token survives", store.get(tokenA))
        assertNull("unpinned token evicted", store.get(tokenC))
        store.setPinned(emptySet())
        store.clear()
        assertEquals(0, store.size())
    }

    @Test
    fun remoteImageCacheIsByteBoundedAndEvictsLeastRecentlyUsed() {
        val cache = RemoteImageCache(maxBytes = 10)
        val a = RemoteImage(ByteArray(4), "image/png")
        val b = RemoteImage(ByteArray(4), "image/png")
        val c = RemoteImage(ByteArray(4), "image/png")
        cache.put("a", a)
        cache.put("b", b)
        // Touch "a" so "b" becomes the least recently used entry.
        assertSame(a, cache.get("a"))
        cache.put("c", c)
        assertSame(a, cache.get("a"))
        assertNull(cache.get("b"))
        assertSame(c, cache.get("c"))
        assertEquals(2, cache.size())
        assertEquals(8L, cache.bytes())

        val oversized = RemoteImage(ByteArray(11), "image/png")
        cache.put("d", oversized)
        assertNull("single entry over the byte cap is not cached", cache.get("d"))
        assertEquals(8L, cache.bytes())

        cache.clear()
        assertEquals(0, cache.size())
        assertEquals(0L, cache.bytes())
    }

    @Test
    fun remoteImageLoaderCachesSuccessfulFetchesAndClears() {
        var fetches = 0
        val loader = RemoteImageLoader(
            fetch = {
                fetches++
                RemoteImage(ByteArray(8), "image/png")
            },
            cache = RemoteImageCache(maxBytes = 1024)
        )
        assertEquals(8, loader.load("https://example.com/a.png")?.bytes?.size)
        assertEquals(8, loader.load("https://example.com/a.png")?.bytes?.size)
        assertEquals("second load hits cache", 1, fetches)
        assertEquals(1, loader.cacheSize())
        assertNull(loader.load("javascript:alert(1)"))
        loader.clearCache()
        assertEquals(0, loader.cacheSize())
        assertEquals(0L, loader.cacheBytes())
    }

    // ------------------------------------------------------------------
    // Placeholder injection
    // ------------------------------------------------------------------

    @Test
    fun injectRemoteImagesFillsProxySrcWithLazyOnErrorFallback() {
        val html = "<p>" + remotePlaceholder("https://example.com/a.png") + "</p>"
        var calls = 0
        val injected = injectRemoteImages(html) {
            calls++
            "https://appassets.androidplatform.net/remote-media/r1"
        }
        assertEquals(1, calls)
        assertTrue(
            injected,
            injected.contains(
                "<span class=\"qmdv-image is-loaded\" role=\"img\" alt=\"pic\" " +
                    "data-remote-src=\"https://example.com/a.png\">"
            )
        )
        assertTrue(
            injected,
            injected.contains(
                "src=\"https://appassets.androidplatform.net/remote-media/r1\""
            )
        )
        assertTrue(injected.contains("loading=\"lazy\""))
        assertTrue(injected.contains("decoding=\"async\""))
        assertTrue(injected.contains("onerror="))
        assertFalse(injected, injected.contains(" src=\"https://example.com"))

        // Disabled / unresolved stays an unmodified placeholder with no src.
        val untouched = injectRemoteImages(html) { null }
        assertEquals(html, untouched)
        assertFalse(untouched.contains(" src=\""))
        assertFalse(untouched.contains("is-loaded"))

        // Resolver output outside the local proxy origin is refused.
        val rejected = injectRemoteImages(html) { "https://evil.example/a.png" }
        assertEquals(html, rejected)
        assertFalse(rejected.contains("evil.example/a.png\" "))
        assertFalse(rejected.contains("is-loaded"))
    }

    @Test
    fun injectRemoteImagesCapsMemoizesAndLimitsAttempts() {
        val many = (0 until 300).joinToString("") { i ->
            remotePlaceholder("https://example.com/$i.png")
        }
        var calls = 0
        val capped = injectRemoteImages(many) {
            calls++
            "https://appassets.androidplatform.net/remote-media/r$calls"
        }
        assertEquals(RemoteMediaStore.DEFAULT_MAX_ENTRIES, calls)
        assertEquals(
            RemoteMediaStore.DEFAULT_MAX_ENTRIES,
            Regex("qmdv-image is-loaded").findAll(capped).count()
        )

        val duplicate = remotePlaceholder("https://example.com/same.png").repeat(4)
        var memoCalls = 0
        val memoized = injectRemoteImages(duplicate) {
            memoCalls++
            "https://appassets.androidplatform.net/remote-media/r1"
        }
        assertEquals("duplicate URL resolves once", 1, memoCalls)
        assertEquals(4, Regex("qmdv-image is-loaded").findAll(memoized).count())

        var failedCalls = 0
        val failures = injectRemoteImages(duplicate) {
            failedCalls++
            null
        }
        assertEquals("negative result is memoized", 1, failedCalls)
        assertFalse(failures.contains("is-loaded"))

        val missingMany = (0 until 2000).joinToString("") { i ->
            remotePlaceholder("https://example.com/missing$i.png")
        }
        var attempts = 0
        injectRemoteImages(missingMany) {
            attempts++
            null
        }
        assertEquals(RemoteMediaStore.DEFAULT_MAX_ENTRIES * 2, attempts)
    }

    // ------------------------------------------------------------------
    // Helpers
    // ------------------------------------------------------------------

    private fun remotePlaceholder(url: String): String =
        "<span class=\"qmdv-image\" role=\"img\" alt=\"pic\" data-remote-src=\"$url\">" +
            "<img class=\"qmdv-md-img\" data-remote-src=\"$url\" alt=\"pic\">" +
            "<span class=\"qmdv-image-fallback\">pic</span></span>"

    private fun ftyp(majorBrand: String): ByteArray {
        val bytes = ByteArray(24)
        writeInt(bytes, 0, 24)
        bytes[4] = 'f'.code.toByte()
        bytes[5] = 't'.code.toByte()
        bytes[6] = 'y'.code.toByte()
        bytes[7] = 'p'.code.toByte()
        for (i in 0 until 4) {
            bytes[8 + i] = majorBrand[i].code.toByte()
            bytes[16 + i] = majorBrand[i].code.toByte()
        }
        return bytes
    }

    private fun pngBytes(width: Int, height: Int): ByteArray {
        val bytes = ByteArray(24)
        val signature = intArrayOf(0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a)
        for (i in signature.indices) {
            bytes[i] = signature[i].toByte()
        }
        bytes[12] = 'I'.code.toByte()
        bytes[13] = 'H'.code.toByte()
        bytes[14] = 'D'.code.toByte()
        bytes[15] = 'R'.code.toByte()
        writeInt(bytes, 16, width)
        writeInt(bytes, 20, height)
        return bytes
    }

    private fun writeInt(bytes: ByteArray, offset: Int, value: Int) {
        bytes[offset] = (value ushr 24).toByte()
        bytes[offset + 1] = (value ushr 16).toByte()
        bytes[offset + 2] = (value ushr 8).toByte()
        bytes[offset + 3] = value.toByte()
    }

    @Test
    fun fetcherPinsResolvedAddressAndPreservesOriginalHostAndTlsVerification() {
        val public = InetAddress.getByName("93.184.216.34")
        val png = pngBytes(2, 2)

        var httpConn: FakeHttpURLConnection? = null
        val httpFetcher = RemoteImageFetcher(
            dnsResolver = { listOf(public) },
            connectionFactory = { url ->
                FakeHttpURLConnection(url, 200, body = png).also { httpConn = it }
            }
        )
        httpFetcher.fetch("http://example.com:8080/pic.png")
        assertNotNull(httpConn)
        assertEquals("93.184.216.34", httpConn!!.url.host)
        assertEquals(8080, httpConn!!.url.port)
        assertEquals("example.com:8080", httpConn!!.getRequestProperty("Host"))

        var httpsConn: FakeHttpsURLConnection? = null
        var verifiedHost: String? = null
        val httpsFetcher = RemoteImageFetcher(
            dnsResolver = { listOf(public) },
            connectionFactory = { url ->
                FakeHttpsURLConnection(
                    url,
                    200,
                    body = png,
                    baseVerifier = HostnameVerifier { host, _ ->
                        verifiedHost = host
                        true
                    }
                ).also { httpsConn = it }
            }
        )
        httpsFetcher.fetch("https://cdn.example.com/pic.png")
        assertNotNull(httpsConn)
        assertEquals("93.184.216.34", httpsConn!!.url.host)
        assertEquals("cdn.example.com", httpsConn!!.getRequestProperty("Host"))
        val factory = httpsConn!!.sslSocketFactory as PinnedAddressSSLSocketFactory
        assertEquals("cdn.example.com", factory.originalHost)
        assertEquals(443, factory.originalPort)
        assertEquals(listOf(public), factory.pinnedAddresses)
        assertTrue(httpsConn!!.hostnameVerifier.verify("93.184.216.34", FakeSslSession()))
        assertEquals("cdn.example.com", verifiedHost)

        // Pre-connected socket pointing to a rebound/unpinned IP must be refused.
        val reboundSocket = object : Socket() {
            override fun isConnected(): Boolean = true
            override fun getInetAddress(): InetAddress = InetAddress.getByName("127.0.0.1")
        }
        try {
            factory.createSocket(reboundSocket, "cdn.example.com", 443, true)
            fail("unpinned TLS socket must be rejected")
        } catch (expected: IOException) {
            // expected
        }
    }

    @Test
    fun sanitizeSvgStripsBypassesAndRunsInLinearTime() {
        val malicious = (
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>" +
                "<?xml-stylesheet type=\"text/xsl\" href=\"https://evil.example/x.xsl\"?>" +
                "<!DOCTYPE svg [<!ENTITY x \"y\">]>" +
                "<svg/onload=alert(1) width=\"10\" height=\"10\">" +
                "<svg:script>alert(2)</svg:script>" +
                "<foreignObject><body xmlns=\"http://www.w3.org/1999/xhtml\"><script>alert(3)</script></body></foreignObject>" +
                "<a href=\"data:text/html,<script>alert(4)</script>\">bad</a>" +
                "<a href=\"&#x6a;avascript:alert(5)\">obf</a>" +
                "<image href=\"data:image/svg+xml;base64,PHN2Zz4=\"/>" +
                "<image href=\"data:image/png;base64,AAAA\"/>" +
                "<rect style=\"fill:url(https://evil.example/x);color:red\"/>" +
                "<rect style=\"fill:#fff\"/>" +
                "<set attributeName=\"onload\" to=\"alert(6)\"/>" +
                "<use href=\"#local\"/>" +
                "<script>unclosed_payload_after_here"
            )
        val out = sanitizeSvg(malicious)
        assertFalse(out, out.contains("xml-stylesheet", ignoreCase = true))
        assertFalse(out, out.contains("DOCTYPE", ignoreCase = true))
        assertFalse(out, out.contains("onload", ignoreCase = true))
        assertFalse(out, out.contains("script", ignoreCase = true))
        assertFalse(out, out.contains("foreignObject", ignoreCase = true))
        assertFalse(out, out.contains("data:text/html", ignoreCase = true))
        assertFalse(out, out.contains("javascript", ignoreCase = true))
        assertFalse(out, out.contains("&#x6a;", ignoreCase = true))
        assertFalse(out, out.contains("data:image/svg+xml", ignoreCase = true))
        assertFalse(out, out.contains("evil.example", ignoreCase = true))
        assertFalse(out, out.contains("unclosed_payload_after_here"))
        assertTrue(out, out.contains("href=\"#local\""))
        assertTrue(out, out.contains("data:image/png;base64,AAAA"))
        assertTrue(out, out.contains("style=\"fill:#fff\""))

        // O(N) check: repeated unclosed <script> tags must finish immediately.
        val bomb = "<svg>" + "<script>x".repeat(20_000)
        val startMs = System.nanoTime()
        val sanitizedBomb = sanitizeSvg(bomb)
        val elapsedMs = (System.nanoTime() - startMs) / 1_000_000L
        assertEquals("<svg>", sanitizedBomb)
        assertTrue("sanitizeSvg took too long: ${elapsedMs}ms", elapsedMs < 2_000L)
    }

    private fun ftypWithSize(majorBrand: String, declaredSize: Int, totalSize: Int): ByteArray {
        val bytes = ByteArray(totalSize)
        writeInt(bytes, 0, declaredSize)
        bytes[4] = 'f'.code.toByte()
        bytes[5] = 't'.code.toByte()
        bytes[6] = 'y'.code.toByte()
        bytes[7] = 'p'.code.toByte()
        for (i in 0 until 4) {
            bytes[8 + i] = majorBrand[i].code.toByte()
        }
        return bytes
    }

    private class FakeHttpsURLConnection(
        url: URL,
        private val code: Int,
        private val headers: Map<String, String> = emptyMap(),
        private val body: ByteArray = ByteArray(0),
        private val contentEncoding: String? = null,
        baseVerifier: HostnameVerifier = HostnameVerifier { _, _ -> true }
    ) : HttpsURLConnection(url) {
        private val props = HashMap<String, String>()
        private var verifier: HostnameVerifier = baseVerifier
        private var factory: SSLSocketFactory = SSLSocketFactory.getDefault() as SSLSocketFactory
        override fun disconnect() = Unit
        override fun usingProxy(): Boolean = false
        override fun connect() = Unit
        override fun getResponseCode(): Int = code
        override fun getHeaderField(name: String?): String? =
            headers[name?.lowercase(Locale.ROOT)]
        override fun getContentEncoding(): String? = contentEncoding
        override fun getInputStream(): InputStream = ByteArrayInputStream(body)
        override fun setRequestProperty(key: String?, value: String?) {
            if (key != null && value != null) props[key] = value
        }
        override fun getRequestProperty(key: String?): String? = key?.let { props[it] }
        override fun getCipherSuite(): String = "TLS_AES_128_GCM_SHA256"
        override fun getLocalCertificates(): Array<Certificate>? = null
        override fun getServerCertificates(): Array<Certificate> = emptyArray()
        override fun getHostnameVerifier(): HostnameVerifier = verifier
        override fun setHostnameVerifier(v: HostnameVerifier) {
            verifier = v
        }
        override fun getSSLSocketFactory(): SSLSocketFactory = factory
        override fun setSSLSocketFactory(sf: SSLSocketFactory) {
            factory = sf
        }
    }

    private class FakeSslSession : SSLSession {
        override fun getId(): ByteArray = ByteArray(0)
        override fun getSessionContext() = null
        override fun getCreationTime(): Long = 0L
        override fun getLastAccessedTime(): Long = 0L
        override fun invalidate() = Unit
        override fun isValid(): Boolean = true
        override fun putValue(name: String?, value: Any?) = Unit
        override fun getValue(name: String?): Any? = null
        override fun removeValue(name: String?) = Unit
        override fun getValueNames(): Array<String> = emptyArray()
        override fun getPeerCertificates(): Array<Certificate> = emptyArray()
        override fun getLocalCertificates(): Array<Certificate>? = null
        @Suppress("DEPRECATION")
        override fun getPeerCertificateChain(): Array<javax.security.cert.X509Certificate> = emptyArray()
        override fun getPeerPrincipal(): Principal? = null
        override fun getLocalPrincipal(): Principal? = null
        override fun getCipherSuite(): String = "TLS_AES_128_GCM_SHA256"
        override fun getProtocol(): String = "TLSv1.3"
        override fun getPeerHost(): String = "93.184.216.34"
        override fun getPeerPort(): Int = 443
        override fun getPacketBufferSize(): Int = 0
        override fun getApplicationBufferSize(): Int = 0
    }

    private class FakeHttpURLConnection(
        url: URL,
        private val code: Int,
        private val headers: Map<String, String> = emptyMap(),
        private val body: ByteArray = ByteArray(0),
        private val contentEncoding: String? = null
    ) : HttpURLConnection(url) {
        private val props = HashMap<String, String>()
        override fun disconnect() = Unit
        override fun usingProxy(): Boolean = false
        override fun connect() = Unit
        override fun getResponseCode(): Int = code
        override fun getHeaderField(name: String?): String? =
            headers[name?.lowercase(Locale.ROOT)]
        override fun getContentEncoding(): String? = contentEncoding
        override fun getInputStream(): InputStream = ByteArrayInputStream(body)
        override fun setRequestProperty(key: String?, value: String?) {
            if (key != null && value != null) props[key] = value
        }
        override fun getRequestProperty(key: String?): String? = key?.let { props[it] }
    }
}
