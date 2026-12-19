package dev.qmdv.app

import java.io.ByteArrayOutputStream
import java.io.IOException
import java.io.InputStream
import java.net.HttpURLConnection
import java.net.InetAddress
import java.net.InetSocketAddress
import java.net.Socket
import java.net.URI
import java.net.URL
import java.util.Locale
import java.util.zip.GZIPInputStream
import java.util.zip.InflaterInputStream
import javax.net.ssl.HostnameVerifier
import javax.net.ssl.HttpsURLConnection
import javax.net.ssl.SSLSocketFactory

/** Hard byte ceilings for remote images fetched through the app proxy. */
internal const val MAX_REMOTE_IMAGE_BYTES = 16L * 1024 * 1024
internal const val MAX_REMOTE_SVG_BYTES = 8L * 1024 * 1024
internal const val MAX_REMOTE_IMAGE_URL_LENGTH = 4096
internal const val MAX_REDIRECTS = 5
internal const val MAX_REMOTE_REDIRECTS = MAX_REDIRECTS
internal const val REMOTE_CONNECT_TIMEOUT_MS = 5_000
internal const val REMOTE_READ_TIMEOUT_MS = 10_000
internal const val REMOTE_IMAGE_CACHE_MAX_BYTES = 10L * 1024 * 1024

internal const val REMOTE_MEDIA_HOST = "appassets.androidplatform.net"
internal const val REMOTE_MEDIA_PATH_PREFIX = "/remote-media/"
internal const val REMOTE_MEDIA_URL_PREFIX =
    "https://$REMOTE_MEDIA_HOST$REMOTE_MEDIA_PATH_PREFIX"

/** A validated image downloaded by [RemoteImageFetcher]. */
internal class RemoteImage(val bytes: ByteArray, val mimeType: String)

/**
 * Validate a Markdown remote image URL and return it unchanged, or `null`
 * when it must stay an inert placeholder.
 *
 * Only absolute `http://` / `https://` URLs with a host and without userinfo
 * are accepted. Whitespace, control characters, backslashes, the app's own
 * asset origin and every other scheme (`javascript:`, `data:`, `file:`, …)
 * are rejected.
 */
internal fun validateRemoteImageUrl(raw: String): String? {
    if (raw.isEmpty() || raw.length > MAX_REMOTE_IMAGE_URL_LENGTH) {
        return null
    }
    for (ch in raw) {
        if (ch.isWhitespace() || ch.code < 0x20 || ch.code == 0x7f || ch == '\\') {
            return null
        }
    }
    val lower = raw.lowercase(Locale.ROOT)
    if (!lower.startsWith("http://") && !lower.startsWith("https://")) {
        return null
    }
    val uri = runCatching { URI(raw) }.getOrNull() ?: return null
    val scheme = uri.scheme?.lowercase(Locale.ROOT)
    if (scheme != "http" && scheme != "https") {
        return null
    }
    if (!uri.isAbsolute || uri.isOpaque) {
        return null
    }
    if (uri.rawUserInfo != null) {
        return null
    }
    val host = uri.host
    if (host.isNullOrBlank()) {
        return null
    }
    // Never let a document point the proxy back at the app's asset origin.
    if (host.equals(REMOTE_MEDIA_HOST, ignoreCase = true)) {
        return null
    }
    val port = uri.port
    if (port !in -1..65535) {
        return null
    }
    return raw
}

/**
 * True when [address] is not a globally routable unicast address.
 *
 * Blocks loopback, private/site-local (`10/8`, `172.16/12`, `192.168/16`,
 * `fc00::/7`), link-local (`169.254/16`, `fe80::/10`), any-local/unspecified
 * (`0.0.0.0/8`, `::`), multicast, broadcast/reserved and carrier-grade NAT
 * (`100.64.0.0/10`) ranges. IPv4-mapped IPv6 addresses are checked as IPv4.
 */
internal fun isBlockedRemoteAddress(address: InetAddress): Boolean {
    if (address.isAnyLocalAddress ||
        address.isLoopbackAddress ||
        address.isLinkLocalAddress ||
        address.isSiteLocalAddress ||
        address.isMulticastAddress
    ) {
        return true
    }
    val bytes = address.address
    if (bytes.size == 4) {
        return isBlockedRemoteIpv4(bytes, 0)
    }
    if (bytes.size == 16) {
        // IPv4-mapped ::ffff:a.b.c.d
        var mapped = true
        for (i in 0 until 10) {
            if (bytes[i].toInt() != 0) {
                mapped = false
                break
            }
        }
        if (mapped &&
            (bytes[10].toInt() and 0xff) == 0xff &&
            (bytes[11].toInt() and 0xff) == 0xff
        ) {
            return isBlockedRemoteIpv4(bytes, 12)
        }
        // IPv4-compatible ::/96 (also covers :: and ::1)
        if (mapped && bytes[10].toInt() == 0 && bytes[11].toInt() == 0) {
            return true
        }
        val b0 = bytes[0].toInt() and 0xff
        val b1 = bytes[1].toInt() and 0xff
        val b2 = bytes[2].toInt() and 0xff
        val b3 = bytes[3].toInt() and 0xff
        // Unique local fc00::/7
        if ((b0 and 0xfe) == 0xfc) {
            return true
        }
        // Link-local fe80::/10 and deprecated site-local fec0::/10
        if (b0 == 0xfe && (b1 and 0xc0) == 0x80) {
            return true
        }
        if (b0 == 0xfe && (b1 and 0xc0) == 0xc0) {
            return true
        }
        // Multicast ff00::/8
        if (b0 == 0xff) {
            return true
        }
        // NAT64 64:ff9b::/96 can embed an internal IPv4 destination.
        if (b0 == 0x00 && b1 == 0x64 && b2 == 0xff && b3 == 0x9b) {
            return true
        }
        // 6to4 2002::/16 can embed an internal IPv4 destination.
        if (b0 == 0x20 && b1 == 0x02) {
            return true
        }
        // Teredo 2001:0000::/32 tunneling prefix.
        if (b0 == 0x20 && b1 == 0x01 && b2 == 0x00 && b3 == 0x00) {
            return true
        }
        return false
    }
    return true
}

private fun isBlockedRemoteIpv4(bytes: ByteArray, offset: Int): Boolean {
    val a0 = bytes[offset].toInt() and 0xff
    val a1 = bytes[offset + 1].toInt() and 0xff
    val a2 = bytes[offset + 2].toInt() and 0xff
    if (a0 == 0) return true // 0.0.0.0/8
    if (a0 == 10) return true // 10.0.0.0/8
    if (a0 == 127) return true // 127.0.0.0/8 loopback
    if (a0 == 169 && a1 == 254) return true // 169.254.0.0/16 link-local
    if (a0 == 172 && a1 in 16..31) return true // 172.16.0.0/12 private
    if (a0 == 192 && a1 == 0 && a2 == 0) return true // 192.0.0.0/24 protocol assignments
    if (a0 == 192 && a1 == 0 && a2 == 2) return true // 192.0.2.0/24 TEST-NET-1
    if (a0 == 192 && a1 == 168) return true // 192.168.0.0/16 private
    if (a0 == 198 && (a1 == 18 || a1 == 19)) return true // 198.18.0.0/15 benchmarking
    if (a0 == 198 && a1 == 51 && a2 == 100) return true // 198.51.100.0/24 TEST-NET-2
    if (a0 == 203 && a1 == 0 && a2 == 113) return true // 203.0.113.0/24 TEST-NET-3
    if (a0 == 100 && a1 in 64..127) return true // 100.64.0.0/10 CGNAT
    if (a0 >= 224) return true // multicast + reserved + broadcast
    return false
}

/** Inverse of [isBlockedRemoteAddress], exposed for readable policy checks. */
internal fun isPublicRemoteAddress(address: InetAddress): Boolean =
    !isBlockedRemoteAddress(address)

/**
 * Resolve [host] and reject the whole lookup when any answer is a private /
 * loopback / link-local / otherwise blocked address. Every redirect hop calls
 * this again, so a public host cannot bounce to an internal IP.
 */
internal fun resolvePublicRemoteAddresses(
    host: String,
    resolver: (String) -> List<InetAddress>
): List<InetAddress> {
    val cleanHost = host.trim('[', ']')
    if (cleanHost.isEmpty()) {
        throw IOException("Empty remote image host")
    }
    val addresses = runCatching { resolver(cleanHost) }
        .getOrElse { throw IOException("DNS lookup failed for remote image host") }
    if (addresses.isEmpty()) {
        throw IOException("No addresses for remote image host")
    }
    if (addresses.any { isBlockedRemoteAddress(it) }) {
        throw IOException("Blocked private or non-routable remote image address")
    }
    return addresses
}

/**
 * `HttpURLConnection`-based remote image fetcher with strict SSRF, redirect,
 * size, format and pixel limits. Zero external dependencies.
 */
internal class RemoteImageFetcher(
    private val dnsResolver: (String) -> List<InetAddress> = { host ->
        InetAddress.getAllByName(host).toList()
    },
    private val connectionFactory: (URL) -> HttpURLConnection = { url ->
        url.openConnection() as HttpURLConnection
    }
) {
    fun fetch(rawUrl: String): RemoteImage {
        var current = validateRemoteImageUrl(rawUrl)
            ?: throw IOException("Invalid remote image URL")
        var redirects = 0
        while (true) {
            val url = URL(current)
            validateRemoteImageUrl(url.toString())
                ?: throw IOException("Invalid remote image URL")
            val host = url.host ?: throw IOException("Remote image URL has no host")
            // Validate every resolved IP on every hop (including redirects)
            // and pin the connection to those verified addresses to defeat
            // DNS-rebinding (TOCTOU) SSRF.
            val resolvedAddresses = resolvePublicRemoteAddresses(host, dnsResolver)
            val pinnedUrl = buildPinnedUrl(url, resolvedAddresses.first())
            val connection = connectionFactory(pinnedUrl)
            try {
                configurePinnedConnection(connection, url, resolvedAddresses)
                val code = connection.responseCode
                if (code in 300..399) {
                    current = resolveRedirectUrl(connection, url, redirects)
                    redirects++
                    continue
                }
                if (code != HttpURLConnection.HTTP_OK) {
                    throw IOException("Remote image HTTP $code")
                }
                val bytes = readRemoteResponseBody(connection)
                return decodeRemoteImage(bytes)
            } finally {
                runCatching { connection.disconnect() }
            }
        }
    }

    private fun configurePinnedConnection(
        connection: HttpURLConnection,
        url: URL,
        resolvedAddresses: List<InetAddress>
    ) {
        connection.instanceFollowRedirects = false
        connection.connectTimeout = REMOTE_CONNECT_TIMEOUT_MS
        connection.readTimeout = REMOTE_READ_TIMEOUT_MS
        connection.requestMethod = "GET"
        connection.useCaches = false
        connection.setRequestProperty("Host", buildHostHeader(url))
        if (connection is HttpsURLConnection) {
            val originalHost = url.host.trim('[', ']')
            val targetPort = if (url.port > 0) {
                url.port
            } else {
                url.defaultPort.takeIf { it > 0 } ?: 443
            }
            val baseSocketFactory = connection.sslSocketFactory
                ?: SSLSocketFactory.getDefault() as SSLSocketFactory
            connection.sslSocketFactory = PinnedAddressSSLSocketFactory(
                delegate = baseSocketFactory,
                pinnedAddresses = resolvedAddresses,
                originalHost = originalHost,
                originalPort = targetPort,
                connectTimeoutMs = REMOTE_CONNECT_TIMEOUT_MS
            )
            val baseVerifier = connection.hostnameVerifier
                ?: HttpsURLConnection.getDefaultHostnameVerifier()
            connection.hostnameVerifier = HostnameVerifier { _, session ->
                baseVerifier.verify(originalHost, session)
            }
        }
        connection.setRequestProperty(
            "Accept",
            "image/png,image/jpeg,image/webp,image/gif,image/svg+xml," +
                "image/bmp,image/x-icon,image/avif,image/apng," +
                "image/tiff,image/heic,image/heif,*/*;q=0.1"
        )
        connection.setRequestProperty("Accept-Encoding", "identity")
        connection.setRequestProperty("User-Agent", "qmdv-android")
    }

    private fun resolveRedirectUrl(
        connection: HttpURLConnection,
        url: URL,
        redirects: Int
    ): String {
        if (redirects >= MAX_REDIRECTS) {
            throw IOException("Too many remote image redirects")
        }
        val location = connection.getHeaderField("Location")
            ?: throw IOException("Redirect without Location")
        val resolved = runCatching {
            URL(url, location.trim()).toString()
        }.getOrNull() ?: throw IOException("Invalid redirect location")
        return validateRemoteImageUrl(resolved)
            ?: throw IOException("Unsafe remote image redirect")
    }

    private fun readRemoteResponseBody(connection: HttpURLConnection): ByteArray {
        val rawStream = connection.inputStream
            ?: throw IOException("Remote image has no body")
        val encoding = connection.contentEncoding
            ?.trim()
            ?.lowercase(Locale.ROOT)
        val stream = when (encoding) {
            null, "", "identity" -> rawStream
            "gzip", "x-gzip" -> GZIPInputStream(rawStream)
            "deflate" -> InflaterInputStream(rawStream)
            else -> throw IOException("Unsupported remote image encoding")
        }
        return readBoundedRemoteBytes(stream, MAX_REMOTE_IMAGE_BYTES)
    }
}

private fun buildPinnedUrl(url: URL, address: InetAddress): URL {
    val literal = address.hostAddress?.substringBefore('%')
        ?: throw IOException("Resolved remote image address has no IP literal")
    val hostLiteral = if (literal.contains(':')) "[$literal]" else literal
    return URL(url.protocol, hostLiteral, url.port, url.file)
}

private fun buildHostHeader(url: URL): String {
    val rawHost = url.host
    val formattedHost = if (rawHost.contains(':') && !rawHost.startsWith("[")) {
        "[$rawHost]"
    } else {
        rawHost
    }
    val port = url.port
    val defaultPort = url.defaultPort
    return if (port != -1 && port != defaultPort) {
        "$formattedHost:$port"
    } else {
        formattedHost
    }
}

/**
 * [SSLSocketFactory] that pins TLS connections to pre-validated [InetAddress]
 * entries while preserving the original hostname for SNI.
 */
internal class PinnedAddressSSLSocketFactory(
    private val delegate: SSLSocketFactory,
    val pinnedAddresses: List<InetAddress>,
    val originalHost: String,
    val originalPort: Int,
    private val connectTimeoutMs: Int
) : SSLSocketFactory() {
    private fun isPinned(address: InetAddress?): Boolean {
        if (address == null) {
            return false
        }
        val raw = address.address
        return pinnedAddresses.any { it.address.contentEquals(raw) }
    }

    private fun openConnectedSocket(port: Int): Socket {
        val targetPort = if (port > 0) port else originalPort
        var lastError: IOException? = null
        for (address in pinnedAddresses) {
            val plain = Socket()
            try {
                plain.connect(InetSocketAddress(address, targetPort), connectTimeoutMs)
                return try {
                    delegate.createSocket(plain, originalHost, targetPort, true)
                } catch (e: IOException) {
                    runCatching { plain.close() }
                    throw e
                } catch (e: RuntimeException) {
                    runCatching { plain.close() }
                    throw e
                }
            } catch (e: IOException) {
                runCatching { plain.close() }
                lastError = e
            }
        }
        throw lastError ?: IOException("Failed to connect to pinned remote image address")
    }

    override fun getDefaultCipherSuites(): Array<String> = delegate.defaultCipherSuites

    override fun getSupportedCipherSuites(): Array<String> = delegate.supportedCipherSuites

    override fun createSocket(): Socket =
        throw IOException("Unconnected sockets are not supported for pinned TLS connections")

    override fun createSocket(s: Socket?, host: String?, port: Int, autoClose: Boolean): Socket {
        val targetPort = if (port > 0) port else originalPort
        if (s != null && s.isConnected) {
            if (!isPinned(s.inetAddress)) {
                if (autoClose) {
                    runCatching { s.close() }
                }
                throw IOException("Blocked unpinned remote image TLS socket")
            }
            return delegate.createSocket(s, originalHost, targetPort, autoClose)
        }
        return openConnectedSocket(targetPort)
    }

    override fun createSocket(host: String?, port: Int): Socket = openConnectedSocket(port)

    override fun createSocket(
        host: String?,
        port: Int,
        localHost: InetAddress?,
        localPort: Int
    ): Socket = openConnectedSocket(port)

    override fun createSocket(host: InetAddress?, port: Int): Socket = openConnectedSocket(port)

    override fun createSocket(
        address: InetAddress?,
        port: Int,
        localAddress: InetAddress?,
        localPort: Int
    ): Socket = openConnectedSocket(port)
}

/** Read the response body enforcing a hard byte ceiling. */
private fun readBoundedRemoteBytes(input: InputStream, limit: Long): ByteArray {
    BoundedInputStream(input, limit).use { bounded ->
        val output = ByteArrayOutputStream()
        val buffer = ByteArray(16 * 1024)
        while (true) {
            val read = bounded.read(buffer)
            if (read < 0) {
                break
            }
            output.write(buffer, 0, read)
        }
        return output.toByteArray()
    }
}

/** Validate format, sanitize SVG and enforce byte/pixel bounds. */
internal fun decodeRemoteImage(bytes: ByteArray): RemoteImage {
    if (bytes.isEmpty()) {
        throw IOException("Empty remote image")
    }
    val mime = detectRemoteImageFormat(bytes)
        ?: throw IOException("Unsupported or non-image content")
    if (mime == "image/svg+xml") {
        if (bytes.size > MAX_REMOTE_SVG_BYTES) {
            throw IOException("Remote SVG exceeds size limit")
        }
        val sanitized = sanitizeSvg(String(bytes, Charsets.UTF_8))
        val sanitizedBytes = sanitized.toByteArray(Charsets.UTF_8)
        if (sanitizedBytes.size > MAX_REMOTE_SVG_BYTES) {
            throw IOException("Remote SVG exceeds size limit")
        }
        val header = sanitized.take(4096)
        val (width, height) = parseSvgDimensions(header)
        validateRemoteImageDimensions(width, height, requireKnown = false)
        return RemoteImage(sanitizedBytes, mime)
    }
    val (width, height) = rasterDimensions(mime, bytes)
    // PNG/JPEG/GIF/WebP have lightweight header parsers and were always strictly
    // validated. Newer formats (BMP/ICO/TIFF and ISO-BMFF HEIC/AVIF) may be
    // decoded by the platform transcoder, which enforces MAX_IMAGE_EDGE /
    // MAX_IMAGE_PIXELS on the decoded header; still reject impossible values.
    val requireKnown = mime in CORE_REMOTE_RASTER_MIMES
    validateRemoteImageDimensions(width, height, requireKnown = requireKnown)
    return RemoteImage(bytes, mime)
}

private val CORE_REMOTE_RASTER_MIMES = setOf(
    "image/png",
    "image/jpeg",
    "image/gif",
    "image/webp"
)

/** Kept for existing callers; now delegates to [sniffImageMime]. */
internal fun detectRemoteImageFormat(bytes: ByteArray): String? = sniffImageMime(bytes)

/**
 * Magic-byte image sniffing for remote responses. Accepts PNG, JPEG, WebP,
 * GIF, BMP, ICO, TIFF, AVIF/HEIC ISO-BMFF (`ftyp`) and SVG; HTML/JS/text and
 * unknown binary payloads return `null`.
 */
internal fun sniffImageMime(bytes: ByteArray): String? {
    if (bytes.size >= 8 &&
        bytes[0] == 0x89.toByte() && bytes[1] == 0x50.toByte() &&
        bytes[2] == 0x4e.toByte() && bytes[3] == 0x47.toByte() &&
        bytes[4] == 0x0d.toByte() && bytes[5] == 0x0a.toByte() &&
        bytes[6] == 0x1a.toByte() && bytes[7] == 0x0a.toByte()
    ) {
        return "image/png"
    }
    if (bytes.size >= 3 &&
        bytes[0] == 0xff.toByte() && bytes[1] == 0xd8.toByte() &&
        bytes[2] == 0xff.toByte()
    ) {
        return "image/jpeg"
    }
    if (bytes.size >= 6) {
        val head = String(bytes, 0, 6, Charsets.ISO_8859_1)
        if (head == "GIF87a" || head == "GIF89a") {
            return "image/gif"
        }
    }
    if (bytes.size >= 12 &&
        String(bytes, 0, 4, Charsets.ISO_8859_1) == "RIFF" &&
        String(bytes, 8, 4, Charsets.ISO_8859_1) == "WEBP"
    ) {
        return "image/webp"
    }
    if (bytes.size >= 2 &&
        bytes[0] == 'B'.code.toByte() && bytes[1] == 'M'.code.toByte()
    ) {
        return "image/bmp"
    }
    if (bytes.size >= 4 &&
        bytes[0] == 0.toByte() && bytes[1] == 0.toByte() &&
        bytes[2] == 1.toByte() && bytes[3] == 0.toByte()
    ) {
        return "image/x-icon"
    }
    if (bytes.size >= 4 &&
        ((bytes[0] == 'I'.code.toByte() && bytes[1] == 'I'.code.toByte() &&
            bytes[2] == 42.toByte() && bytes[3] == 0.toByte()) ||
            (bytes[0] == 'M'.code.toByte() && bytes[1] == 'M'.code.toByte() &&
                bytes[2] == 0.toByte() && bytes[3] == 42.toByte()))
    ) {
        return "image/tiff"
    }
    sniffIsoBmffImageMime(bytes)?.let { return it }
    val headLength = minOf(bytes.size, 2048)
    val head = String(bytes, 0, headLength, Charsets.UTF_8)
        .removePrefix("\uFEFF")
        .trimStart()
        .lowercase(Locale.ROOT)
    if (head.contains("<html") || head.contains("<!doctype html")) {
        return null
    }
    if (head.startsWith("<svg") ||
        ((head.startsWith("<?xml") ||
            head.startsWith("<!--") ||
            head.startsWith("<!doctype svg")) && head.contains("<svg"))
    ) {
        return "image/svg+xml"
    }
    return null
}

private val ISO_BMFF_AVIF_BRANDS = setOf("avif", "avis")
private val ISO_BMFF_HEIC_BRANDS = setOf("heic", "heix", "hevc", "mif1", "msf1")

private const val MAX_ISO_BMFF_FTYP_BYTES = 256

private fun sniffIsoBmffImageMime(bytes: ByteArray): String? {
    if (bytes.size < 16) {
        return null
    }
    if (String(bytes, 4, 4, Charsets.ISO_8859_1) != "ftyp") {
        return null
    }
    val declaredSize = readBigEndianInt(bytes, 0)
    if (declaredSize !in 16..bytes.size) {
        return null
    }
    val limit = minOf(declaredSize, MAX_ISO_BMFF_FTYP_BYTES)
    val brands = ArrayList<String>(8)
    brands.add(String(bytes, 8, 4, Charsets.ISO_8859_1).lowercase(Locale.ROOT))
    var offset = 16
    while (offset + 4 <= limit) {
        brands.add(String(bytes, offset, 4, Charsets.ISO_8859_1).lowercase(Locale.ROOT))
        offset += 4
    }
    if (brands.any { it in ISO_BMFF_AVIF_BRANDS }) {
        return "image/avif"
    }
    if (brands.any { it in ISO_BMFF_HEIC_BRANDS }) {
        return "image/heic"
    }
    return null
}

private fun validateRemoteImageDimensions(
    width: Int?,
    height: Int?,
    requireKnown: Boolean
) {
    if (width == null || height == null) {
        if (requireKnown) {
            throw IOException("Unknown remote image dimensions")
        }
        return
    }
    if (width <= 0 || height <= 0) {
        throw IOException("Invalid remote image dimensions")
    }
    if (width > MAX_IMAGE_EDGE || height > MAX_IMAGE_EDGE) {
        throw IOException("Remote image edge exceeds limit")
    }
    if (width.toLong() * height.toLong() > MAX_IMAGE_PIXELS) {
        throw IOException("Remote image pixel count exceeds limit")
    }
}

private fun rasterDimensions(mime: String, bytes: ByteArray): Pair<Int?, Int?> =
    when (mime) {
        "image/png" -> pngDimensions(bytes)
        "image/gif" -> gifDimensions(bytes)
        "image/jpeg" -> jpegDimensions(bytes)
        "image/webp" -> webpDimensions(bytes)
        "image/bmp" -> bmpDimensions(bytes)
        "image/x-icon" -> icoDimensions(bytes)
        "image/tiff" -> tiffDimensions(bytes)
        else -> null to null
    }

private fun bmpDimensions(bytes: ByteArray): Pair<Int?, Int?> {
    if (bytes.size < 26) return null to null
    val width = readLittleEndianInt(bytes, 18)
    val rawHeight = readLittleEndianInt(bytes, 22)
    val height = if (rawHeight == Int.MIN_VALUE) 0 else kotlin.math.abs(rawHeight)
    return width to height
}

private fun icoDimensions(bytes: ByteArray): Pair<Int?, Int?> {
    if (bytes.size < 8) return null to null
    val count = (bytes[4].toInt() and 0xff) or ((bytes[5].toInt() and 0xff) shl 8)
    if (count <= 0) return null to null
    val rawWidth = bytes[6].toInt() and 0xff
    val rawHeight = bytes[7].toInt() and 0xff
    return (if (rawWidth == 0) 256 else rawWidth) to
        (if (rawHeight == 0) 256 else rawHeight)
}

private fun tiffDimensions(bytes: ByteArray): Pair<Int?, Int?> {
    if (bytes.size < 8) return null to null
    val little = bytes[0] == 'I'.code.toByte() && bytes[1] == 'I'.code.toByte()
    val big = bytes[0] == 'M'.code.toByte() && bytes[1] == 'M'.code.toByte()
    if (!little && !big) return null to null
    fun u16(offset: Int): Int = if (little) {
        (bytes[offset].toInt() and 0xff) or
            ((bytes[offset + 1].toInt() and 0xff) shl 8)
    } else {
        ((bytes[offset].toInt() and 0xff) shl 8) or
            (bytes[offset + 1].toInt() and 0xff)
    }
    fun u32(offset: Int): Long = if (little) {
        (bytes[offset].toLong() and 0xff) or
            ((bytes[offset + 1].toLong() and 0xff) shl 8) or
            ((bytes[offset + 2].toLong() and 0xff) shl 16) or
            ((bytes[offset + 3].toLong() and 0xff) shl 24)
    } else {
        ((bytes[offset].toLong() and 0xff) shl 24) or
            ((bytes[offset + 1].toLong() and 0xff) shl 16) or
            ((bytes[offset + 2].toLong() and 0xff) shl 8) or
            (bytes[offset + 3].toLong() and 0xff)
    }
    val ifdOffset = u32(4)
    if (ifdOffset < 8 || ifdOffset > bytes.size - 2) return null to null
    val entryCount = u16(ifdOffset.toInt())
    var width: Int? = null
    var height: Int? = null
    for (index in 0 until entryCount) {
        val entry = ifdOffset.toInt() + 2 + index * 12
        if (entry + 12 > bytes.size) break
        val tag = u16(entry)
        if (tag != 256 && tag != 257) continue
        val type = u16(entry + 2)
        val valueCount = u32(entry + 4)
        if (valueCount <= 0 || valueCount > 4) continue
        val value = when (type) {
            3 -> u16(entry + 8).toLong()
            4 -> u32(entry + 8)
            else -> continue
        }
        if (value <= 0 || value > Int.MAX_VALUE) continue
        if (tag == 256) width = value.toInt() else height = value.toInt()
    }
    return width to height
}

private fun readLittleEndianInt(bytes: ByteArray, offset: Int): Int =
    (bytes[offset].toInt() and 0xff) or
        ((bytes[offset + 1].toInt() and 0xff) shl 8) or
        ((bytes[offset + 2].toInt() and 0xff) shl 16) or
        ((bytes[offset + 3].toInt() and 0xff) shl 24)

private fun pngDimensions(bytes: ByteArray): Pair<Int?, Int?> {
    if (bytes.size < 24) return null to null
    val width = readBigEndianInt(bytes, 16)
    val height = readBigEndianInt(bytes, 20)
    return width to height
}

private fun gifDimensions(bytes: ByteArray): Pair<Int?, Int?> {
    if (bytes.size < 10) return null to null
    val width = (bytes[6].toInt() and 0xff) or ((bytes[7].toInt() and 0xff) shl 8)
    val height = (bytes[8].toInt() and 0xff) or ((bytes[9].toInt() and 0xff) shl 8)
    return width to height
}

private fun jpegDimensions(bytes: ByteArray): Pair<Int?, Int?> {
    var index = 2
    while (index + 3 < bytes.size) {
        if ((bytes[index].toInt() and 0xff) != 0xff) {
            index++
            continue
        }
        var marker = bytes[index + 1].toInt() and 0xff
        while (marker == 0xff && index + 2 < bytes.size) {
            index++
            marker = bytes[index + 1].toInt() and 0xff
        }
        if (marker == 0xd8 || marker == 0x01 || marker in 0xd0..0xd7) {
            index += 2
            continue
        }
        if (marker == 0xd9 || marker == 0xda) {
            break
        }
        if (index + 3 >= bytes.size) {
            break
        }
        val length = ((bytes[index + 2].toInt() and 0xff) shl 8) or
            (bytes[index + 3].toInt() and 0xff)
        if (length < 2 || index + 2 + length > bytes.size) {
            break
        }
        val isSof = marker in 0xc0..0xc3 ||
            marker in 0xc5..0xc7 ||
            marker in 0xc9..0xcb ||
            marker in 0xcd..0xcf
        if (isSof) {
            if (index + 8 >= bytes.size) {
                break
            }
            val height = ((bytes[index + 5].toInt() and 0xff) shl 8) or
                (bytes[index + 6].toInt() and 0xff)
            val width = ((bytes[index + 7].toInt() and 0xff) shl 8) or
                (bytes[index + 8].toInt() and 0xff)
            return width to height
        }
        index += 2 + length
    }
    return null to null
}

private fun webpDimensions(bytes: ByteArray): Pair<Int?, Int?> {
    if (bytes.size < 16) return null to null
    val chunk = String(bytes, 12, 4, Charsets.ISO_8859_1)
    return when (chunk) {
        "VP8X" -> {
            if (bytes.size < 30) return null to null
            val width = 1 + ((bytes[24].toInt() and 0xff) or
                ((bytes[25].toInt() and 0xff) shl 8) or
                ((bytes[26].toInt() and 0xff) shl 16))
            val height = 1 + ((bytes[27].toInt() and 0xff) or
                ((bytes[28].toInt() and 0xff) shl 8) or
                ((bytes[29].toInt() and 0xff) shl 16))
            width to height
        }
        "VP8L" -> {
            if (bytes.size < 25 || (bytes[20].toInt() and 0xff) != 0x2f) {
                return null to null
            }
            val bits = (bytes[21].toInt() and 0xff) or
                ((bytes[22].toInt() and 0xff) shl 8) or
                ((bytes[23].toInt() and 0xff) shl 16) or
                ((bytes[24].toInt() and 0xff) shl 24)
            val width = (bits and 0x3fff) + 1
            val height = ((bits ushr 14) and 0x3fff) + 1
            width to height
        }
        "VP8 " -> {
            if (bytes.size < 30 ||
                (bytes[23].toInt() and 0xff) != 0x9d ||
                (bytes[24].toInt() and 0xff) != 0x01 ||
                (bytes[25].toInt() and 0xff) != 0x2a
            ) {
                return null to null
            }
            val width = ((bytes[26].toInt() and 0xff) or
                ((bytes[27].toInt() and 0xff) shl 8)) and 0x3fff
            val height = ((bytes[28].toInt() and 0xff) or
                ((bytes[29].toInt() and 0xff) shl 8)) and 0x3fff
            width to height
        }
        else -> null to null
    }
}

private fun readBigEndianInt(bytes: ByteArray, offset: Int): Int =
    ((bytes[offset].toInt() and 0xff) shl 24) or
        ((bytes[offset + 1].toInt() and 0xff) shl 16) or
        ((bytes[offset + 2].toInt() and 0xff) shl 8) or
        (bytes[offset + 3].toInt() and 0xff)

/** Bounded LRU cache of fetched remote images, accounted by byte size. */
internal class RemoteImageCache(
    private val maxBytes: Long = REMOTE_IMAGE_CACHE_MAX_BYTES
) {
    private val entries = LinkedHashMap<String, RemoteImage>(16, 0.75f, true)
    private var totalBytes = 0L

    @Synchronized
    fun get(url: String): RemoteImage? = entries[url]

    @Synchronized
    fun put(url: String, image: RemoteImage) {
        entries.remove(url)?.let { totalBytes -= it.bytes.size.toLong() }
        val size = image.bytes.size.toLong()
        if (size > maxBytes) {
            return
        }
        entries[url] = image
        totalBytes += size
        val iterator = entries.entries.iterator()
        while (totalBytes > maxBytes && iterator.hasNext()) {
            val eldest = iterator.next()
            if (eldest.key == url) {
                continue
            }
            totalBytes -= eldest.value.bytes.size.toLong()
            iterator.remove()
        }
    }

    @Synchronized
    fun clear() {
        entries.clear()
        totalBytes = 0L
    }

    @Synchronized
    fun size(): Int = entries.size

    @Synchronized
    fun bytes(): Long = totalBytes
}

/**
 * Bounded token -> validated remote URL map backing `/remote-media/<token>`.
 * Mirrors [LocalMediaStore]: opaque tokens, LRU eviction, pinning by cached
 * pages and reservations for in-flight renders.
 */
class RemoteMediaStore(private val maxEntries: Int = DEFAULT_MAX_ENTRIES) {
    data class Entry(val url: String)

    private val limit = maxEntries.coerceAtLeast(1)
    private val entries = LinkedHashMap<String, Entry>(16, 0.75f, true)
    private val pinned = HashSet<String>()
    private val reserved = HashMap<String, Int>()
    private var sequence = 0L

    /**
     * Register a validated remote URL and return its opaque token. Returns
     * `null` for unsafe / malformed URLs. Existing URLs reuse their token.
     */
    @Synchronized
    fun register(rawUrl: String, reserve: Boolean = false): String? {
        val url = validateRemoteImageUrl(rawUrl) ?: return null
        for ((token, entry) in entries) {
            if (entry.url == url) {
                entries[token] = entry
                if (reserve) {
                    reserved[token] = (reserved[token] ?: 0) + 1
                }
                return token
            }
        }
        val token = "r${++sequence}"
        entries[token] = Entry(url)
        if (reserve) {
            reserved[token] = (reserved[token] ?: 0) + 1
        }
        evictOverflow(keepToken = token)
        return token
    }

    @Synchronized
    fun release(tokens: Collection<String>) {
        if (tokens.isEmpty()) {
            return
        }
        for (token in tokens) {
            val count = reserved[token] ?: continue
            if (count <= 1) {
                reserved.remove(token)
            } else {
                reserved[token] = count - 1
            }
        }
        evictOverflow()
    }

    @Synchronized
    fun get(token: String): Entry? = entries[token]

    @Synchronized
    fun setPinned(tokens: Set<String>) {
        pinned.clear()
        pinned.addAll(tokens)
        evictOverflow()
    }

    @Synchronized
    fun clear() {
        entries.clear()
        pinned.clear()
        reserved.clear()
    }

    private fun evictOverflow(keepToken: String? = null) {
        if (entries.size <= limit) {
            return
        }
        val iterator = entries.entries.iterator()
        while (entries.size > limit && iterator.hasNext()) {
            val key = iterator.next().key
            if (key == keepToken || key in pinned || key in reserved) {
                continue
            }
            iterator.remove()
        }
    }

    @Synchronized
    fun size(): Int = entries.size

    companion object {
        const val DEFAULT_MAX_ENTRIES = 256
    }
}

/** Fetch-through facade combining [RemoteImageFetcher] and [RemoteImageCache]. */
internal class RemoteImageLoader(
    private val fetch: (String) -> RemoteImage = { RemoteImageFetcher().fetch(it) },
    private val cache: RemoteImageCache = RemoteImageCache()
) {
    fun load(rawUrl: String): RemoteImage? {
        val url = validateRemoteImageUrl(rawUrl) ?: return null
        cache.get(url)?.let { return it }
        val image = runCatching { fetch(url) }.getOrNull() ?: return null
        cache.put(url, image)
        return image
    }

    fun clearCache() = cache.clear()

    fun cacheSize(): Int = cache.size()

    fun cacheBytes(): Long = cache.bytes()
}

/**
 * Fill `src` for remote Markdown image placeholders rendered by the Rust
 * renderer when [resolve] returns a safe proxy URL. Mirrors
 * [injectResolvedImages]: unresolved placeholders stay styled text, results
 * are memoized per raw URL, resolution is capped at [maxResolutions]
 * (matching [RemoteMediaStore.DEFAULT_MAX_ENTRIES]) and at most
 * [maxAttempts] resolver calls are made. Resolved images carry
 * `loading="lazy" decoding="async"` and an inline `onerror` that falls back
 * to the placeholder.
 */
internal fun injectRemoteImages(
    html: String,
    maxResolutions: Int = RemoteMediaStore.DEFAULT_MAX_ENTRIES,
    maxAttempts: Int = maxResolutions * 2,
    resolve: (String) -> String?
): String {
    if (!html.contains("data-remote-src")) {
        return html
    }
    var resolvedCount = 0
    var attempts = 0
    val resolvedBySrc = HashMap<String, String?>()
    return MD_REMOTE_IMAGE_PLACEHOLDER.replace(html) { match ->
        val attrs = match.groupValues[1]
        val escapedSrc = match.groupValues[2]
        val escapedAlt = match.groupValues[3]
        val fallback = match.groupValues[4]
        if (resolvedCount >= maxResolutions) {
            return@replace match.value
        }
        val rawSrc = unescapeHtmlText(escapedSrc)
        val url = if (resolvedBySrc.containsKey(rawSrc)) {
            resolvedBySrc[rawSrc]
        } else {
            if (attempts >= maxAttempts) {
                return@replace match.value
            }
            attempts++
            val resolved = runCatching { resolve(rawSrc) }.getOrNull()
                ?.takeIf { it.startsWith(REMOTE_MEDIA_URL_PREFIX) }
            resolvedBySrc[rawSrc] = resolved
            resolved
        }
        if (url.isNullOrBlank()) {
            return@replace match.value
        }
        resolvedCount++
        "<span class=\"qmdv-image is-loaded\"$attrs>" +
            "<img class=\"qmdv-md-img\" data-remote-src=\"$escapedSrc\" " +
            "alt=\"$escapedAlt\" " +
            "src=\"${escapeHtmlText(url)}\" loading=\"lazy\" decoding=\"async\" " +
            "referrerpolicy=\"no-referrer\" " +
            "onerror=\"this.removeAttribute('src');var w=this.closest('.qmdv-image');" +
            "if(w)w.classList.remove('is-loaded');\">" +
            "<span class=\"qmdv-image-fallback\">$fallback</span></span>"
    }
}

private val MD_REMOTE_IMAGE_PLACEHOLDER = Regex(
    "<span class=\"qmdv-image\"([^>]*)>" +
        "<img class=\"qmdv-md-img\" data-remote-src=\"([^\"]*)\" alt=\"([^\"]*)\">" +
        "<span class=\"qmdv-image-fallback\">(.*?)</span></span>",
    RegexOption.DOT_MATCHES_ALL
)
