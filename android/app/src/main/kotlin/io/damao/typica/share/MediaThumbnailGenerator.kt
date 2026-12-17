package io.damao.typica.share

import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.media.MediaMetadataRetriever
import android.os.Build
import java.io.ByteArrayOutputStream
import java.io.File
import kotlin.math.max
import kotlin.math.roundToInt

data class GeneratedThumbnail(
    val bytes: ByteArray,
    val mimeType: String,
) {
    override fun equals(other: Any?): Boolean {
        if (this === other) return true
        if (other !is GeneratedThumbnail) return false
        return mimeType == other.mimeType && bytes.contentEquals(other.bytes)
    }

    override fun hashCode(): Int {
        var result = bytes.contentHashCode()
        result = 31 * result + mimeType.hashCode()
        return result
    }
}

interface MediaThumbnailGenerator {
    fun generateImageThumbnail(
        imageBytes: ByteArray,
        mimeType: String,
        maxDimensionPx: Int = 512,
    ): GeneratedThumbnail?

    fun generateVideoPoster(
        videoFile: File,
        mimeType: String,
        maxDimensionPx: Int = 512,
    ): GeneratedThumbnail?
}

class AndroidMediaThumbnailGenerator : MediaThumbnailGenerator {
    override fun generateImageThumbnail(
        imageBytes: ByteArray,
        mimeType: String,
        maxDimensionPx: Int,
    ): GeneratedThumbnail? {
        if (imageBytes.isEmpty() || maxDimensionPx <= 0) {
            return null
        }
        return runCatching {
            val bounds = BitmapFactory.Options().apply {
                inJustDecodeBounds = true
            }
            BitmapFactory.decodeByteArray(imageBytes, 0, imageBytes.size, bounds)
            val rawWidth = bounds.outWidth
            val rawHeight = bounds.outHeight
            if (rawWidth <= 0 || rawHeight <= 0) {
                return null
            }

            var sampleSize = 1
            val longestSide = max(rawWidth, rawHeight)
            while (longestSide / (sampleSize * 2) >= maxDimensionPx) {
                sampleSize *= 2
            }

            val decodeOpts = BitmapFactory.Options().apply {
                inSampleSize = sampleSize
            }
            val decoded = BitmapFactory.decodeByteArray(imageBytes, 0, imageBytes.size, decodeOpts)
                ?: return null
            encodeScaledWebp(decoded, maxDimensionPx)
        }.getOrNull()
    }

    override fun generateVideoPoster(
        videoFile: File,
        mimeType: String,
        maxDimensionPx: Int,
    ): GeneratedThumbnail? {
        if (!videoFile.isFile || maxDimensionPx <= 0) {
            return null
        }
        return runCatching {
            val retriever = MediaMetadataRetriever()
            val frame = try {
                retriever.setDataSource(videoFile.absolutePath)
                retriever.getFrameAtTime(0L, MediaMetadataRetriever.OPTION_CLOSEST_SYNC)
                    ?: retriever.getFrameAtTime(-1L)
            } finally {
                runCatching { retriever.release() }
            } ?: return null
            encodeScaledWebp(frame, maxDimensionPx)
        }.getOrNull()
    }

    private fun encodeScaledWebp(source: Bitmap, maxDimensionPx: Int): GeneratedThumbnail? {
        val scaled = scaleDownBitmap(source, maxDimensionPx)
        return try {
            val out = ByteArrayOutputStream()
            val format = webpLossyFormat()
            val ok = scaled.compress(format, 80, out)
            val bytes = out.toByteArray()
            if (!ok || bytes.isEmpty()) {
                null
            } else {
                GeneratedThumbnail(bytes = bytes, mimeType = "image/webp")
            }
        } finally {
            if (scaled !== source) {
                scaled.recycle()
            }
            source.recycle()
        }
    }

    private fun scaleDownBitmap(source: Bitmap, maxDimensionPx: Int): Bitmap {
        val width = source.width
        val height = source.height
        val longest = max(width, height)
        if (longest <= maxDimensionPx || width <= 0 || height <= 0) {
            return source
        }
        val ratio = maxDimensionPx.toFloat() / longest.toFloat()
        val targetWidth = (width * ratio).roundToInt().coerceAtLeast(1)
        val targetHeight = (height * ratio).roundToInt().coerceAtLeast(1)
        return Bitmap.createScaledBitmap(source, targetWidth, targetHeight, true)
    }

    @Suppress("DEPRECATION")
    private fun webpLossyFormat(): Bitmap.CompressFormat {
        return if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            Bitmap.CompressFormat.WEBP_LOSSY
        } else {
            Bitmap.CompressFormat.WEBP
        }
    }
}
