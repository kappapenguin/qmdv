package dev.qmdv.app

import android.net.Uri
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import java.io.ByteArrayInputStream
import java.io.InputStream

/** Pure Kotlin logic for standalone images, local media tokens and Markdown images. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34])
class ImageSupportTest {

    @Test
    fun imageNamesAndMimeTypesAreRecognised() {
        for ((name, mime) in mapOf(
            "photo.png" to "image/png",
            "photo.PNG" to "image/png",
            "holiday.jpg" to "image/jpeg",
            "holiday.JPEG" to "image/jpeg",
            "photo.jfif" to "image/jpeg",
            "photo.JFIF" to "image/jpeg",
            "anim.webp" to "image/webp",
            "anim.gif" to "image/gif",
            "diagram.svg" to "image/svg+xml",
            "bitmap.bmp" to "image/bmp",
            "bitmap.BMP" to "image/bmp",
            "favicon.ico" to "image/x-icon",
            "photo.avif" to "image/avif",
            "anim.apng" to "image/apng",
            "scan.tif" to "image/tiff",
            "scan.tiff" to "image/tiff",
            "photo.heic" to "image/heic",
            "photo.heif" to "image/heif",
            "raw.dng" to "image/x-adobe-dng",
            "photo.jxl" to "image/jxl"
        )) {
            assertTrue(name, isImageName(name))
            assertEquals(name, mime, imageMimeForName(name))
        }
        for (name in listOf("README.md", "main.rs", "noext", ".png", "pic.png.bak", "")) {
            assertFalse(name, isImageName(name))
            assertNull(name, imageMimeForName(name))
        }
        assertEquals("image/jpeg", normalizeImageMime("image/jpg"))
        assertEquals("image/png", normalizeImageMime("IMAGE/PNG; charset=binary"))
        assertEquals("image/svg+xml", normalizeImageMime("image/svg+xml"))
        for (mime in SUPPORTED_IMAGE_MIMES) {
            assertEquals(mime, normalizeImageMime(mime))
        }
        // Unknown image/* subtypes are accepted so the handler can transcode them.
        assertEquals("image/x-vendor-raw", normalizeImageMime("image/x-vendor-raw"))
        assertEquals("image/x-canon-cr2", normalizeImageMime("IMAGE/X-CANON-CR2; q=1"))
        assertNull(normalizeImageMime("text/plain"))
        assertNull(normalizeImageMime("application/pdf"))
        assertNull(normalizeImageMime("image/"))
        assertNull(normalizeImageMime("image/png bad"))
        assertNull(normalizeImageMime(null))
    }

    @Test
    fun webViewNativeFormatsAreSeparatedFromTranscodedFormats() {
        val native = listOf(
            "image/png", "image/jpeg", "image/webp", "image/gif", "image/svg+xml",
            "image/bmp", "image/x-bmp", "image/x-ms-bmp", "image/x-icon",
            "image/vnd.microsoft.icon", "image/avif", "image/apng"
        )
        for (mime in native) {
            assertTrue("expected native: $mime", isWebViewNativeImageMime(mime))
            assertTrue("expected supported: $mime", mime in SUPPORTED_IMAGE_MIMES)
        }
        for (mime in listOf(
            "image/tiff",
            "image/heic",
            "image/heif",
            "image/heic-sequence",
            "image/heif-sequence",
            "image/x-adobe-dng",
            "image/jxl",
            "image/x-canon-cr2"
        )) {
            assertFalse("expected transcode: $mime", isWebViewNativeImageMime(mime))
            assertTrue("expected supported/transcodable: $mime", normalizeImageMime(mime) != null)
        }
        assertFalse(isWebViewNativeImageMime("text/plain"))
        assertFalse(isWebViewNativeImageMime(""))
    }

    @Test
    fun dimensionAndTranscodeHelpersFallBackSafelyOnUnknownFormats() {
        // Unknown / corrupt data must never throw or decode a bitmap.
        assertEquals(null to null, decodeImageDimensions(byteArrayOf(1, 2, 3), "image/x-unknown"))
        assertEquals(null to null, decodeImageDimensions(ByteArray(0), "image/heic"))
        assertNull(transcodeImageToPng(ByteArray(0)))
        assertNull(transcodeImageToPng("not an image".toByteArray()))
        assertNull(transcodeImageToPng(ByteArray((MAX_IMAGE_BYTES + 1).toInt())))
        // SVG header measurement still works for the SVG MIME.
        val svg = "<svg viewBox=\"0 0 64 48\"></svg>".toByteArray()
        assertEquals(64 to 48, decodeImageDimensions(svg, "image/svg+xml"))
        // Bounded reads reject streams above the byte ceiling.
        val overLimit = ByteArray(16)
        assertNull(readBoundedImageBytes({ ByteArrayInputStream(overLimit) }, limit = 8))
        val exact = readBoundedImageBytes({ ByteArrayInputStream(overLimit) }, limit = 16)
        assertNotNull(exact)
        assertEquals(16, exact!!.size)
    }

    @Test
    fun byteSizesAndImageMetadataAreFormattedForTheFooter() {
        assertEquals("0 B", formatByteSize(-1L))
        assertEquals("512 B", formatByteSize(512L))
        assertEquals("1.5 KB", formatByteSize(1536L))
        assertEquals("1.0 MB", formatByteSize(1024L * 1024L))
        assertEquals("1.0 GB", formatByteSize(1024L * 1024L * 1024L))
        assertEquals("1920 × 1080  ·  2.0 MB", formatImageMeta(2L * 1024L * 1024L, 1920, 1080))
        assertEquals("2.0 MB", formatImageMeta(2L * 1024L * 1024L, null, null))
        assertEquals("1920 × 1080", formatImageMeta(-1L, 1920, 1080))
    }

    @Test
    fun svgDimensionsComeFromWidthHeightOrViewBox() {
        assertEquals(
            120 to 80,
            parseSvgDimensions("<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"120\" height=\"80\">")
        )
        assertEquals(
            640 to 480,
            parseSvgDimensions("<svg viewBox=\"0 0 640 480\" width=\"100%\" height=\"100%\">")
        )
        assertEquals(
            100 to 200,
            parseSvgDimensions("<svg width='100px' height='200px' viewBox='0 0 10 20'>")
        )
        assertEquals(null to null, parseSvgDimensions("<html></html>"))
    }

    @Test
    fun svgHeaderReadsChunkedStreamsToEofOrBufferFull() {
        val svg = "<svg xmlns=\"http://www.w3.org/2000/svg\" " +
            "viewBox=\"0 0 320 240\" width=\"320\" height=\"240\"></svg>"
        val bytes = svg.toByteArray(Charsets.UTF_8)
        for (chunk in listOf(1, 7, 16)) {
            val header = ChunkedInputStream(bytes, chunk).use { readSvgHeader(it) }
            assertEquals("chunk=$chunk", svg, header)
            assertEquals("chunk=$chunk", 320 to 240, parseSvgDimensions(header))
        }
        // Never reads past the header buffer even for a huge stream.
        val huge = ChunkedInputStream(ByteArray(10_000) { 'x'.code.toByte() }, 3)
            .use { readSvgHeader(it) }
        assertEquals(4096, huge.length)
    }

    @Test
    fun imageLimitsRejectOversizedFilesResolutionAndPixelBombs() {
        assertNull(imageLimitError(-1L, 1920, 1080))
        assertNull(imageLimitError(MAX_IMAGE_BYTES, 4000, 4000))
        assertNull(imageLimitError(MAX_IMAGE_BYTES, null, null))
        assertNotNull(imageLimitError(MAX_IMAGE_BYTES + 1L, 100, 100))
        assertNotNull(imageLimitError(100L, MAX_IMAGE_EDGE + 1, 100))
        assertNotNull(imageLimitError(100L, 100, MAX_IMAGE_EDGE + 1))
        assertNotNull(imageLimitError(100L, MAX_IMAGE_EDGE + 1, null))
        // 4001 x 4000 exceeds the 16M pixel budget while both edges are legal.
        assertEquals(16_000_000L, MAX_IMAGE_PIXELS)
        assertNull(imageLimitError(100L, 4000, 4000))
        assertNotNull(imageLimitError(100L, 4001, 4000))
    }

    @Test
    fun boundedInputStreamAllowsLimitBytesAndRejectsOneByteOver() {
        val limit = 4
        val exact = ByteArray(limit) { it.toByte() }
        val exactRead = BoundedInputStream(ByteArrayInputStream(exact), limit.toLong()).use { stream ->
            stream.readBytes()
        }
        assertTrue(exact.contentEquals(exactRead))

        // Single-byte read path: the (limit + 1)-th byte throws IOException.
        val singleByte = BoundedInputStream(ByteArrayInputStream(ByteArray(limit + 1)), limit.toLong())
        singleByte.use { stream ->
            for (i in 0 until limit) {
                assertEquals(0, stream.read())
            }
            val error = runCatching { stream.read() }.exceptionOrNull()
            assertTrue("expected IOException, got $error", error is java.io.IOException)
        }

        // Bulk read path throws as soon as the stream proves it exceeds the limit.
        val bulk = BoundedInputStream(ByteArrayInputStream(ByteArray(limit + 1)), limit.toLong()).use { stream ->
            runCatching {
                val buffer = ByteArray(16)
                while (stream.read(buffer) >= 0) {
                    // drain
                }
            }.exceptionOrNull()
        }
        assertTrue("expected IOException, got $bulk", bulk is java.io.IOException)

        // Delegates are closed cleanly (even after the limit was reached).
        var closed = false
        val delegate = object : InputStream() {
            override fun read(): Int = -1
            override fun close() {
                closed = true
            }
        }
        BoundedInputStream(delegate, limit.toLong()).close()
        assertTrue("delegate must be closed", closed)
    }

    @Test
    fun boundedInputStreamDoesNotThrowOnExactLimitBulkRead() {
        val limit = 4
        val stream = BoundedInputStream(ByteArrayInputStream(ByteArray(limit)), limit.toLong())
        stream.use {
            val buffer = ByteArray(8)
            var total = 0
            while (true) {
                val read = it.read(buffer)
                if (read < 0) break
                total += read
            }
            assertEquals(limit, total)
        }
    }

    @Test
    fun svgDimensionsIgnorePrefixedStrokeAndDataAttributes() {
        // `stroke-width` / `stroke-height` / `data-width` / `data-height` are
        // not the root <svg> dimensions; viewBox remains the fallback.
        assertEquals(
            24 to 24,
            parseSvgDimensions("<svg viewBox=\"0 0 24 24\" stroke-width=\"2\" stroke-height=\"2\">")
        )
        assertEquals(
            48 to 48,
            parseSvgDimensions(
                "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 48 48\" " +
                    "data-width=\"10\" data-height=\"20\" stroke-width=\"2\">"
            )
        )
        assertEquals(
            32 to 16,
            parseSvgDimensions(
                "<svg viewBox=\"0 0 32 16\" data-width=\"99\" data-height=\"99\" " +
                    "width=\"32\" height=\"16\">"
            )
        )
    }

    @Test
    fun relativeImagePathsResolveInsideTheTreeAndRejectEscapes() {
        assertEquals(
            listOf("notes", "assets", "pic.png"),
            resolveRelativePath(listOf("notes"), "./assets/pic.png")
        )
        assertEquals(
            listOf("shared", "pic.png"),
            resolveRelativePath(listOf("notes"), "../shared/pic.png")
        )
        assertNull(resolveRelativePath(listOf("notes"), "../../etc/passwd"))
        assertNull(resolveRelativePath(emptyList(), "../outside.png"))
        assertNull(resolveRelativePath(emptyList(), "/absolute/photo.png"))
        assertNull(resolveRelativePath(emptyList(), "https://example.com/a.png"))
        assertNull(resolveRelativePath(emptyList(), "content://qmdv/doc/a.png"))
        assertNull(resolveRelativePath(emptyList(), "data:image/png;base64,AAAA"))
        assertEquals(
            listOf("notes", "pic.png"),
            resolveRelativePath(listOf("notes"), "pic.png")
        )
        // URL-encoded names are decoded (exactly once).
        assertEquals(
            listOf("notes", "写真 1.png"),
            resolveRelativePath(listOf("notes"), "%E5%86%99%E7%9C%9F%201.png")
        )
        assertEquals(
            listOf("notes", "my pic%1.png"),
            resolveRelativePath(listOf("notes"), "my%20pic%251.png")
        )
    }

    @Test
    fun parentTraversalResolvesOnceFromTheDocumentsRealFolder() {
        // The Rust renderer now passes `../` through verbatim; resolution
        // happens once here against the document's actual folder.
        assertEquals(
            listOf("shared", "pic.png"),
            resolveMarkdownImageSegments(
                "primary:Documents",
                "primary:Documents/notes/readme.md",
                "../shared/pic.png"
            )
        )
        assertEquals(
            listOf("notes", "my pic%1.png"),
            resolveMarkdownImageSegments(
                "primary:Documents",
                "primary:Documents/notes/readme.md",
                "my%20pic%251.png"
            )
        )
        // Paths that escape the SAF tree root are rejected, never collapsed to
        // a sibling of the tree root.
        assertNull(
            resolveMarkdownImageSegments(
                "primary:Documents",
                "primary:Documents/notes/readme.md",
                "../../outside.png"
            )
        )
        assertNull(
            resolveMarkdownImageSegments(
                "primary:Documents",
                "primary:Documents/readme.md",
                "../outside.png"
            )
        )
    }

    @Test
    fun volumeRootTreeResolvesDocumentFolderAndSiblingImages() {
        assertEquals(
            listOf("notes"),
            relativeFolderSegments("primary:", "primary:notes/a.md")
        )
        assertEquals(
            listOf("shared", "pic.png"),
            resolveMarkdownImageSegments("primary:", "primary:notes/a.md", "../shared/pic.png")
        )
        assertEquals(
            listOf("notes", "pic.png"),
            resolveMarkdownImageSegments("primary:", "primary:notes/a.md", "pic.png")
        )
        assertEquals(
            emptyList<String>(),
            relativeFolderSegments("primary:", "primary:a.md")
        )
        // Non-matching non-empty trees still cannot resolve relative paths.
        assertEquals(
            emptyList<String>(),
            relativeFolderSegments("primary:Documents", "primary:Pictures/notes/a.md")
        )
    }

    @Test
    fun folderSegmentsDeriveFromSafDocumentAndTreeIds() {
        assertEquals(
            listOf("notes"),
            relativeFolderSegments("primary:Documents", "primary:Documents/notes/readme.md")
        )
        assertEquals(
            emptyList<String>(),
            relativeFolderSegments("primary:Documents", "primary:Documents/readme.md")
        )
        // Opaque provider ids fall back to the tree root.
        assertEquals(
            emptyList<String>(),
            relativeFolderSegments("primary:Documents", "msf:12345")
        )
        assertEquals(
            listOf("notes", "assets", "pic.png"),
            resolveMarkdownImageSegments(
                "primary:Documents",
                "primary:Documents/notes/readme.md",
                "assets/pic.png"
            )
        )
        assertNull(
            resolveMarkdownImageSegments(
                "primary:Documents",
                "primary:Documents/readme.md",
                "../secret.png"
            )
        )
    }

    @Test
    fun localMediaStoreUsesOpaqueTokensReusesThemAndStaysBounded() {
        val store = LocalMediaStore(maxEntries = 3)
        val uriA = Uri.parse("content://qmdv/doc/a.png")
        val uriB = Uri.parse("content://qmdv/doc/b.png")
        val tokenA = store.register(uriA, "image/png")
        assertFalse(tokenA.contains("content"))
        assertEquals(uriA, store.get(tokenA)?.uri)
        assertEquals("image/png", store.get(tokenA)?.mimeType)
        // Same URI + MIME reuses its token, keeping cached HTML valid.
        assertEquals(tokenA, store.register(uriA, "image/png"))
        assertEquals(1, store.size())

        val tokens = (0 until 4).map { store.register(Uri.parse("content://qmdv/doc/$it.png"), "image/png") }
        assertEquals(3, store.size())
        assertNull("the LRU entry must be evicted", store.get(tokenA))
        assertNotNull(store.get(tokens.last()))
        assertNull(store.get("missing"))
        store.clear()
        assertEquals(0, store.size())
    }

    @Test
    fun localMediaStoreKeepsPinnedTokensAcrossLruChurn() {
        val store = LocalMediaStore(maxEntries = 2)
        val uriA = Uri.parse("content://qmdv/doc/a.png")
        val uriB = Uri.parse("content://qmdv/doc/b.png")
        val uriC = Uri.parse("content://qmdv/doc/c.png")
        val uriD = Uri.parse("content://qmdv/doc/d.png")
        val tokenA = store.register(uriA, "image/png")
        val tokenB = store.register(uriB, "image/png")
        store.setPinned(setOf(tokenA))
        val tokenC = store.register(uriC, "image/png")
        assertEquals("pinned token must survive LRU churn", uriA, store.get(tokenA)?.uri)
        assertNull("oldest unpinned token is evicted", store.get(tokenB))
        assertEquals(uriC, store.get(tokenC)?.uri)
        assertEquals(2, store.size())

        // When every slot is pinned, new tokens stay served alongside them.
        store.setPinned(setOf(tokenA, tokenC))
        val tokenD = store.register(uriD, "image/png")
        assertEquals(uriD, store.get(tokenD)?.uri)
        assertEquals(uriA, store.get(tokenA)?.uri)
        assertEquals(uriC, store.get(tokenC)?.uri)

        // Unpinning trims back to the LRU bound.
        store.setPinned(emptySet())
        assertEquals(2, store.size())
        store.clear()
        assertEquals(0, store.size())
    }

    @Test
    fun localMediaStoreReservationsProtectInFlightRenderTokens() {
        val store = LocalMediaStore(maxEntries = 1)
        val uriA = Uri.parse("content://qmdv/doc/a.png")
        val uriB = Uri.parse("content://qmdv/doc/b.png")
        val tokenA = store.register(uriA, "image/png", reserve = true)
        val tokenB = store.register(uriB, "image/png")
        // The in-flight render's reserved token survives its own later
        // registrations even when the store is full.
        assertEquals(uriA, store.get(tokenA)?.uri)
        assertEquals(uriB, store.get(tokenB)?.uri)
        // Releasing the reservation lets the overflow be trimmed normally.
        store.release(listOf(tokenA))
        assertNull("released token is evicted on the next trim", store.get(tokenA))
        assertEquals(uriB, store.get(tokenB)?.uri)

        // Duplicate registrations are reference counted before release.
        val tokenC = store.register(uriA, "image/png", reserve = true)
        val tokenC2 = store.register(uriA, "image/png", reserve = true)
        assertEquals(tokenC, tokenC2)
        val tokenD = store.register(uriB, "image/png", reserve = true)
        store.release(listOf(tokenC))
        assertEquals(uriA, store.get(tokenC)?.uri)
        store.release(listOf(tokenC2))
        // Still referenced by the second reservation until it is released too.
        assertNull("both reservations released -> evicted", store.get(tokenC))
        assertEquals(uriB, store.get(tokenD)?.uri)

        store.clear()
        assertEquals(0, store.size())
    }

    @Test
    fun injectResolvedImagesFillsSrcOnlyForResolvableLocalImages() {
        val html = "<p>" +
            "<span class=\"qmdv-image\" role=\"img\" alt=\"one\" data-src=\"assets/one.png\">" +
            "<img class=\"qmdv-md-img\" data-src=\"assets/one.png\" alt=\"one\">" +
            "<span class=\"qmdv-image-fallback\">one</span></span>" +
            "<span class=\"qmdv-image\" role=\"img\" alt=\"two\" data-src=\"assets/two.png\">" +
            "<img class=\"qmdv-md-img\" data-src=\"assets/two.png\" alt=\"two\">" +
            "<span class=\"qmdv-image-fallback\">two</span></span></p>"
        val injected = injectResolvedImages(html) { src ->
            if (src == "assets/one.png") {
                "https://appassets.androidplatform.net/local-media/m1"
            } else {
                null
            }
        }
        assertTrue(
            injected,
            injected.contains(
                "<span class=\"qmdv-image is-loaded\" role=\"img\" alt=\"one\" data-src=\"assets/one.png\">"
            )
        )
        assertTrue(injected.contains("src=\"https://appassets.androidplatform.net/local-media/m1\""))
        assertTrue(injected.contains("loading=\"lazy\""))
        assertTrue(injected.contains("decoding=\"async\""))
        assertTrue(injected, injected.contains("onerror="))
        assertTrue(
            "unresolved image must stay a placeholder",
            injected.contains("<span class=\"qmdv-image\" role=\"img\" alt=\"two\" data-src=\"assets/two.png\">")
        )
        assertFalse(injected.contains("local-media/m2"))
        // Non-HTTPS resolver output is refused.
        val rejected = injectResolvedImages(html) { "javascript:alert(1)" }
        assertFalse(rejected, rejected.contains("javascript:"))
    }

    private fun markdownImagePlaceholder(src: String): String =
        "<span class=\"qmdv-image\" role=\"img\" alt=\"x\" data-src=\"$src\">" +
            "<img class=\"qmdv-md-img\" data-src=\"$src\" alt=\"x\">" +
            "<span class=\"qmdv-image-fallback\">x</span></span>"

    @Test
    fun injectResolvedImagesCapsResolutionsAtLocalMediaStoreCapacity() {
        val html = (0 until 300).joinToString("") { i -> markdownImagePlaceholder("a$i.png") }
        var calls = 0
        val injected = injectResolvedImages(html) {
            calls++
            "https://appassets.androidplatform.net/local-media/m$calls"
        }
        assertEquals(256, LocalMediaStore.DEFAULT_MAX_ENTRIES)
        assertEquals(256, calls)
        assertEquals(256, Regex("qmdv-image is-loaded").findAll(injected).count())
        assertTrue(
            "placeholders past the cap stay unresolved",
            injected.contains("<span class=\"qmdv-image\" role=\"img\" alt=\"x\" data-src=\"a299.png\">")
        )
        // An explicit cap still overrides the default.
        val capped = injectResolvedImages(html, maxResolutions = 2) {
            "https://appassets.androidplatform.net/local-media/m1"
        }
        assertEquals(2, Regex("qmdv-image is-loaded").findAll(capped).count())
    }

    @Test
    fun injectResolvedImagesMemoizesDuplicateRawSrc() {
        val placeholder = markdownImagePlaceholder("assets/one.png")
        val html = placeholder.repeat(5)
        var calls = 0
        val injected = injectResolvedImages(html, maxResolutions = 10) {
            calls++
            "https://appassets.androidplatform.net/local-media/m1"
        }
        assertEquals("duplicate rawSrc must resolve only once", 1, calls)
        assertEquals(5, Regex("qmdv-image is-loaded").findAll(injected).count())

        // Negative results are memoized too: repeated missing images do not
        // retry the provider lookup for every placeholder.
        val missing = markdownImagePlaceholder("assets/missing.png").repeat(4)
        var missCalls = 0
        val unresolved = injectResolvedImages(missing, maxResolutions = 10) {
            missCalls++
            null
        }
        assertEquals("failed rawSrc must be memoized as well", 1, missCalls)
        assertFalse(unresolved.contains("qmdv-image is-loaded"))
    }

    @Test
    fun injectResolvedImagesStopsAfterMaxResolutionAttempts() {
        val html = (0 until 2_000).joinToString("") { i ->
            markdownImagePlaceholder("missing$i.png")
        }
        var calls = 0
        val injected = injectResolvedImages(html) {
            calls++
            null
        }
        val expectedMaxAttempts = LocalMediaStore.DEFAULT_MAX_ENTRIES * 2
        assertEquals(
            "massive missing-image pages must stop at maxAttempts",
            expectedMaxAttempts,
            calls
        )
        assertFalse(injected.contains("qmdv-image is-loaded"))

        // The attempt cap is independent from the resolution cap and can be
        // passed explicitly.
        var cappedCalls = 0
        injectResolvedImages(html, maxResolutions = 10, maxAttempts = 3) {
            cappedCalls++
            null
        }
        assertEquals(3, cappedCalls)
    }

    @Test
    fun imageViewerPageHasZoomToggleCheckerboardAndFooter() {
        val page = buildImageViewerPage(
            theme = "light",
            name = "写真 <1>.png",
            imageUrl = "https://appassets.androidplatform.net/local-media/m7",
            meta = "400 × 300  ·  1.2 KB",
            pageVars = ":root{--bg:#f6f7f9;--fg:#24292f}",
            themeScript = "<script></script>",
            toggleActualLabel = "実寸表示",
            toggleFitLabel = "画面に合わせる",
            hint = "タップで切替",
            loadErrorLabel = "画像を読み込めませんでした"
        )
        assertTrue(page.contains("lang=\"ja\" data-theme=\"light\""))
        assertTrue(page, page.contains("user-scalable=yes"))
        assertTrue(page.contains("src=\"https://appassets.androidplatform.net/local-media/m7\""))
        assertTrue(page, page.contains("写真 &lt;1&gt;.png"))
        assertTrue(page, page.contains("400 × 300  ·  1.2 KB"))
        assertTrue("checkerboard missing", page.contains("conic-gradient("))
        assertTrue(page, page.contains("background-size:20px 20px"))
        assertTrue(page, page.contains("img-src 'self' data:"))
        assertTrue(page, page.contains("sizeToggle"))
        assertTrue(page, page.contains("is-actual"))
        assertTrue(page, page.contains("\"実寸表示\""))
        assertTrue(page, page.contains("\"画面に合わせる\""))
        assertTrue(page, page.contains("touch-action:pan-x pan-y pinch-zoom"))
        assertTrue("standalone image needs an error fallback", page.contains("onerror="))
        assertTrue(page, page.contains("id=\"imageError\""))
        assertTrue(page, page.contains("画像を読み込めませんでした"))
    }

    @Test
    fun imageViewerPageClosesOuterScriptBeforeAppendingThemeScript() {
        val themeScript = "<script>window.qmdvApplyTheme=function(m){};</script>"
        val page = buildImageViewerPage(
            theme = "dark",
            name = "photo.png",
            imageUrl = "https://appassets.androidplatform.net/local-media/m9",
            meta = "10 × 10  ·  500 B",
            pageVars = ":root{--bg:#000}",
            themeScript = themeScript,
            toggleActualLabel = "実寸",
            toggleFitLabel = "フィット",
            hint = "タップ",
            loadErrorLabel = "読み込み失敗"
        )
        val opens = Regex("<script\\b").findAll(page).map { it.range.first }.toList()
        val closes = Regex("</script>").findAll(page).map { it.range.first }.toList()
        assertEquals("expected two script elements", 2, opens.size)
        assertEquals("script tags must be balanced", 2, closes.size)
        for (i in 0 until 2) {
            assertTrue("script open/close out of order", opens[i] < closes[i])
            val body = page.substring(opens[i] + "<script".length, closes[i])
            assertFalse("nested <script> inside script element", body.contains("<script"))
            assertFalse("stray </script> inside script element", body.contains("</script>"))
        }
        assertTrue(page.indexOf(themeScript) > closes[0])
        assertTrue(page.contains("window.qmdvApplyTheme=function(m){};"))
    }

    @Test
    fun pageImagePixelBudgetCapsCumulativePixelsAcrossImages() {
        val budget = PageImagePixelBudget(maxPixels = 48_000_000L)
        // Three 4000x4000 (16 MP) images exactly fill the 48 MP page budget.
        assertTrue(budget.tryConsume(4000, 4000))
        assertTrue(budget.tryConsume(4000, 4000))
        assertTrue(budget.tryConsume(4000, 4000))
        // The fourth large image is rejected without blowing the budget.
        assertFalse(budget.tryConsume(4000, 4000))
        // Unknown-dimension images consume the conservative fallback cost.
        val small = PageImagePixelBudget(maxPixels = DEFAULT_UNKNOWN_IMAGE_PIXELS)
        assertTrue(small.tryConsume(null, null))
        assertFalse(small.tryConsume(null, null))
    }

    private class ChunkedInputStream(
        private val data: ByteArray,
        private val maxChunk: Int
    ) : InputStream() {
        private var offset = 0

        override fun read(): Int =
            if (offset >= data.size) -1 else data[offset++].toInt() and 0xff

        override fun read(b: ByteArray, off: Int, len: Int): Int {
            if (offset >= data.size) {
                return -1
            }
            val count = minOf(len, maxChunk, data.size - offset)
            System.arraycopy(data, offset, b, off, count)
            offset += count
            return count
        }
    }
}
