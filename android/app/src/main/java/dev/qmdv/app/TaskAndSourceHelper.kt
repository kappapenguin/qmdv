package dev.qmdv.app

import android.content.ContentResolver
import android.net.Uri

/**
 * Helpers for raw Markdown UTF-8 source slicing (verbatim copy) and safe
 * in-place GFM task-list checkbox toggling over SAF documents.
 */
internal object TaskAndSourceHelper {
    /** Max Markdown UTF-8 bytes retained per tab for raw source copy (4 MiB). */
    const val MAX_SOURCE_COPY_BYTES = 4 * 1024 * 1024

    sealed class TaskToggleOutcome {
        data class Success(val updatedSourceUtf8: ByteArray?) : TaskToggleOutcome()
        object Conflict : TaskToggleOutcome()
        object Failed : TaskToggleOutcome()
    }

    fun decodeUtf8StripBom(bytes: ByteArray): String {
        val offset = if (
            bytes.size >= 3 &&
            bytes[0] == 0xEF.toByte() &&
            bytes[1] == 0xBB.toByte() &&
            bytes[2] == 0xBF.toByte()
        ) {
            3
        } else {
            0
        }
        return String(bytes, offset, bytes.size - offset, Charsets.UTF_8)
    }

    fun extractSourceSliceFromBytes(
        source: ByteArray?,
        startByte: Int,
        endByte: Int
    ): String? {
        if (source == null || source.isEmpty()) {
            return null
        }
        if (startByte < 0 || endByte <= startByte || endByte > source.size) {
            return null
        }
        var safeStart = startByte
        while (safeStart > 0 && (source[safeStart].toInt() and 0xC0) == 0x80) {
            safeStart--
        }
        var safeEnd = endByte
        while (safeEnd < source.size && (source[safeEnd].toInt() and 0xC0) == 0x80) {
            safeEnd++
        }
        val byteLen = safeEnd - safeStart
        if (byteLen <= 0 || byteLen > ClipboardBridge.MAX_CLIPBOARD_CHARS * 4) {
            return null
        }
        val text = String(source, safeStart, byteLen, Charsets.UTF_8)
        return text.takeIf { it.length <= ClipboardBridge.MAX_CLIPBOARD_CHARS }
    }

    fun toggleTaskInSafUri(
        contentResolver: ContentResolver,
        uri: Uri,
        byteOffset: Int,
        checked: Boolean,
        maxWriteBytes: Int = SafDocumentHelper.MAX_TASK_WRITE_BYTES,
        maxSourceBytes: Int = MAX_SOURCE_COPY_BYTES
    ): TaskToggleOutcome = try {
        val currentBytes = SafDocumentHelper.readAllBytesBounded(contentResolver, uri, maxWriteBytes)
        if (currentBytes == null) {
            TaskToggleOutcome.Failed
        } else {
            val updatedBytes = NativeBridge.toggleTaskCheckboxBytesOrNull(
                currentBytes,
                byteOffset,
                checked
            )
            if (updatedBytes == null) {
                TaskToggleOutcome.Conflict
            } else {
                SafDocumentHelper.writeBytesToSafUri(contentResolver, uri, updatedBytes)
                val updatedUtf8 = decodeUtf8StripBom(updatedBytes)
                    .toByteArray(Charsets.UTF_8)
                    .takeIf { it.size <= maxSourceBytes }
                TaskToggleOutcome.Success(updatedUtf8)
            }
        }
    } catch (_: Throwable) {
        TaskToggleOutcome.Failed
    }
}
