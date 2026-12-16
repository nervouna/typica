package io.damao.typica

import io.damao.typica.data.TypicaRepository
import io.damao.typica.share.EndpointValidator
import io.damao.typica.share.HttpTransportResponse
import io.damao.typica.share.ShareBlobUploadCoordinator
import io.damao.typica.share.ShareBlobUploadTransport
import io.damao.typica.share.ShareIngestionCoordinator
import io.damao.typica.share.ShareIngestionPayload
import io.damao.typica.share.SharePayloadClassifier
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import uniffi.typica_ffi.FfiItemKind
import java.io.File
import java.net.URI

class ShareIntentAndSyncTest {

    @get:Rule
    val tempFolder = TemporaryFolder()

    @Test
    fun endpointValidatorRejectsRemoteCleartextHttpWhileAllowingHttpsAndLoopback() {
        assertNotNull(EndpointValidator.normalizedEndpointUrl("https://notes.typica.dev/"))
        assertNotNull(EndpointValidator.normalizedEndpointUrl("http://localhost:8787"))
        assertNotNull(EndpointValidator.normalizedEndpointUrl("http://127.0.0.1:8787/"))
        assertNotNull(EndpointValidator.normalizedEndpointUrl("http://[::1]:8787"))

        assertNull(EndpointValidator.normalizedEndpointUrl("http://example.com"))
        assertNull(EndpointValidator.normalizedEndpointUrl("http://192.168.1.42:8787"))
        assertNull(EndpointValidator.normalizedEndpointUrl("http://typica.workers.dev/v1"))
        assertNull(EndpointValidator.normalizedEndpointUrl("ftp://notes.typica.dev"))
        assertNull(EndpointValidator.normalizedEndpointUrl("javascript:alert(1)"))
        assertFalse(EndpointValidator.isAllowed(URI("http://api.example.com/v1/blobs/upload")))
    }

    @Test
    fun sharePayloadClassifierDetectsAllSupportedFormats() {
        assertEquals(FfiItemKind.MARKDOWN, SharePayloadClassifier.classifyKind("text/plain", "notes.md"))
        assertEquals(FfiItemKind.JSONL, SharePayloadClassifier.classifyKind("application/octet-stream", "events.jsonl"))
        assertEquals(FfiItemKind.JSON, SharePayloadClassifier.classifyKind("application/json", "config.json"))
        assertEquals(FfiItemKind.XML, SharePayloadClassifier.classifyKind("image/svg+xml", "icon.svg"))
        assertEquals(FfiItemKind.HTML, SharePayloadClassifier.classifyKind("text/html", "index.html"))
        assertEquals(FfiItemKind.IMAGE, SharePayloadClassifier.classifyKind("image/png", "photo.png"))
        assertEquals(FfiItemKind.AUDIO, SharePayloadClassifier.classifyKind("audio/mpeg", "voice.mp3"))
        assertEquals(FfiItemKind.VIDEO, SharePayloadClassifier.classifyKind("video/mp4", "clip.mp4"))
        assertEquals(FfiItemKind.FILE, SharePayloadClassifier.classifyKind("application/pdf", "paper.pdf"))
    }

    @Test
    fun shareIngestionWritesOutboxAndStagesBlobsUnderBudget() {
        val baseDir = tempFolder.newFolder("share-base")
        val dbPath = File(baseDir, "typica.db").absolutePath
        val blobsDir = File(baseDir, "blobs").absolutePath

        TypicaRepository.open(dbPath, blobsDir).use { repo ->
            val coordinator = ShareIngestionCoordinator(repo, baseDir)

            val urlResult = coordinator.ingest(
                ShareIngestionPayload.Url(
                    url = "https://typica.dev/roadmap",
                    title = "Typica Roadmap",
                    notes = "Check mobile sync",
                )
            )
            assertEquals(FfiItemKind.LINK, urlResult.item.item.kind)
            assertNull(urlResult.stagedBlob)

            val imageBytes = byteArrayOf(0x89.toByte(), 0x50, 0x4E, 0x47, 1, 2, 3, 4)
            val imageResult = coordinator.ingest(
                ShareIngestionPayload.Image(
                    bytes = imageBytes,
                    filename = "capture.png",
                    mimeType = "image/png",
                    caption = "Screenshot",
                )
            )
            assertEquals(FfiItemKind.IMAGE, imageResult.item.item.kind)
            assertNotNull(imageResult.stagedBlob)
            assertTrue(imageResult.outboxPendingCount >= 2uL)
            assertTrue(imageResult.elapsedMilliseconds < 100.0)

            val multiple = coordinator.ingestAll(
                listOf(
                    ShareIngestionPayload.Markdown("# Shared Heading\nBody", title = null),
                    ShareIngestionPayload.Audio(byteArrayOf(9, 8, 7), "memo.m4a", "audio/m4a", notes = null),
                )
            )
            assertEquals(2, multiple.size)
            assertEquals(2, coordinator.pendingStagedBlobs().size)
        }
    }

    @Test
    fun blobUploadExecutesBeforeSyncAndRejectsRemoteCleartextHttp() = runBlocking {
        val baseDir = tempFolder.newFolder("share-upload")
        val dbPath = File(baseDir, "typica.db").absolutePath
        val blobsDir = File(baseDir, "blobs").absolutePath

        TypicaRepository.open(dbPath, blobsDir).use { repo ->
            val coordinator = ShareIngestionCoordinator(repo, baseDir)
            val ingested = coordinator.ingest(
                ShareIngestionPayload.Video(
                    bytes = byteArrayOf(10, 20, 30, 40),
                    filename = "demo.mp4",
                    mimeType = "video/mp4",
                    notes = null,
                )
            )
            val sha = ingested.stagedBlob!!.sha256

            val callOrder = mutableListOf<String>()
            val transport = object : ShareBlobUploadTransport {
                override suspend fun send(
                    method: String,
                    url: String,
                    headers: Map<String, String>,
                    body: ByteArray?,
                ): HttpTransportResponse {
                    callOrder.add("$method $url")
                    return when {
                        url.endsWith("/v1/blobs/presign") -> HttpTransportResponse(
                            statusCode = 200,
                            body = "{\"exists\":false,\"upload_url\":\"https://r2.typica.dev/upload/$sha\"}".toByteArray(),
                        )
                        url.contains("r2.typica.dev/upload") -> HttpTransportResponse(200, ByteArray(0))
                        url.endsWith("/v1/blobs/commit") -> HttpTransportResponse(200, ByteArray(0))
                        else -> HttpTransportResponse(500, ByteArray(0))
                    }
                }
            }

            val uploader = ShareBlobUploadCoordinator(coordinator, transport)

            var rejectedCleartext = false
            try {
                uploader.flushBlobsAndSync(
                    endpointUrl = "http://remote.example.com",
                    bearerToken = "tok",
                    onSync = { callOrder.add("SYNC") },
                )
            } catch (_: IllegalArgumentException) {
                rejectedCleartext = true
            }
            assertTrue(rejectedCleartext)
            assertTrue(callOrder.isEmpty())
            assertEquals(1, coordinator.pendingStagedBlobs().size)

            val badPresignTransport = object : ShareBlobUploadTransport {
                override suspend fun send(
                    method: String,
                    url: String,
                    headers: Map<String, String>,
                    body: ByteArray?,
                ): HttpTransportResponse {
                    callOrder.add("$method $url")
                    return HttpTransportResponse(
                        statusCode = 200,
                        body = "{\"exists\":false,\"upload_url\":\"http://insecure.r2.example.com/put\"}".toByteArray(),
                    )
                }
            }
            val badPresignUploader = ShareBlobUploadCoordinator(coordinator, badPresignTransport)
            var rejectedPresignCleartext = false
            try {
                badPresignUploader.flushBlobsAndSync(
                    endpointUrl = "https://api.typica.dev",
                    bearerToken = "tok",
                    onSync = { callOrder.add("SYNC") },
                )
            } catch (_: IllegalArgumentException) {
                rejectedPresignCleartext = true
            }
            assertTrue(rejectedPresignCleartext)
            assertFalse(callOrder.contains("SYNC"))
            assertEquals(1, coordinator.pendingStagedBlobs().size)

            callOrder.clear()
            val result = uploader.flushBlobsAndSync(
                endpointUrl = "https://api.typica.dev",
                bearerToken = "tok",
                onSync = { callOrder.add("SYNC") },
            )
            assertEquals(1, result.uploadedBlobs)
            assertTrue(result.syncInvoked)
            assertTrue(coordinator.pendingStagedBlobs().isEmpty())
            assertEquals(
                listOf(
                    "POST https://api.typica.dev/v1/blobs/presign",
                    "PUT https://r2.typica.dev/upload/$sha",
                    "POST https://api.typica.dev/v1/blobs/commit",
                    "SYNC",
                ),
                callOrder,
            )
        }
    }
}
