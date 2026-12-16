package io.damao.typica.share

import android.content.Intent
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.provider.OpenableColumns
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.foundation.background
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Button
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.FilterChip
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import io.damao.typica.data.TypicaRepository
import io.damao.typica.ui.theme.LocalTypicaColors
import io.damao.typica.ui.theme.TypicaAppTheme
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.typica_ffi.FfiFolder
import uniffi.typica_ffi.FfiItemKind
import java.io.ByteArrayOutputStream
import java.io.File

data class ShareStreamAttachment(
    val mimeType: String?,
    val displayName: String?,
    val readBytes: () -> ByteArray?,
)

data class ShareIntentSnapshot(
    val action: String?,
    val subject: String?,
    val sharedText: String?,
    val intentMimeType: String?,
    val attachments: List<ShareStreamAttachment>,
)

data class ShareExtractionOutcome(
    val payloads: List<ShareIngestionPayload>,
    val errorMessage: String? = null,
)

sealed interface ShareLoadState {
    data object Loading : ShareLoadState
    data class Ready(
        val payloads: List<ShareIngestionPayload>,
        val initialTitle: String,
        val folders: List<FfiFolder>,
    ) : ShareLoadState
    data object Empty : ShareLoadState
    data class Error(val message: String) : ShareLoadState
}

object ShareIntentLoader {
    fun extractPayloads(snapshot: ShareIntentSnapshot): ShareExtractionOutcome {
        val payloads = mutableListOf<ShareIngestionPayload>()
        var lastError: String? = null

        for (attachment in snapshot.attachments) {
            val bytes = try {
                attachment.readBytes()
            } catch (err: IllegalArgumentException) {
                return ShareExtractionOutcome(
                    payloads = emptyList(),
                    errorMessage = err.message ?: "Shared attachment could not be read",
                )
            } catch (err: Throwable) {
                lastError = err.message ?: "Failed to read shared attachment"
                null
            }
            if (bytes != null) {
                val mime = attachment.mimeType ?: snapshot.intentMimeType ?: "application/octet-stream"
                val filename = attachment.displayName?.takeIf { it.isNotBlank() } ?: "shared-file"
                val kind = SharePayloadClassifier.classifyKind(mime, filename)
                val payload = when (kind) {
                    FfiItemKind.IMAGE -> ShareIngestionPayload.Image(bytes, filename, mime, snapshot.sharedText)
                    FfiItemKind.AUDIO -> ShareIngestionPayload.Audio(bytes, filename, mime, snapshot.sharedText)
                    FfiItemKind.VIDEO -> ShareIngestionPayload.Video(bytes, filename, mime, snapshot.sharedText)
                    else -> ShareIngestionPayload.FilePayload(bytes, filename, mime, snapshot.sharedText)
                }
                payloads.add(payload)
            }
        }

        val sharedText = snapshot.sharedText
        if (payloads.isEmpty() && !sharedText.isNullOrBlank()) {
            val soleUrl = SharePayloadClassifier.extractHttpUrlIfSoleLink(sharedText)
            if (soleUrl != null) {
                payloads.add(ShareIngestionPayload.Url(url = soleUrl, title = snapshot.subject, notes = null))
            } else if (SharePayloadClassifier.looksLikeMarkdown(sharedText) || snapshot.intentMimeType == "text/markdown") {
                payloads.add(ShareIngestionPayload.Markdown(body = sharedText, title = snapshot.subject))
            } else {
                payloads.add(ShareIngestionPayload.Text(body = sharedText, title = snapshot.subject))
            }
        }

        return ShareExtractionOutcome(
            payloads = payloads,
            errorMessage = if (payloads.isEmpty()) lastError else null,
        )
    }

    suspend fun load(
        ioDispatcher: CoroutineDispatcher = Dispatchers.IO,
        extract: () -> ShareExtractionOutcome,
        loadFolders: () -> List<FfiFolder>,
    ): ShareLoadState = withContext(ioDispatcher) {
        val extraction = runCatching { extract() }.getOrElse { err ->
            return@withContext ShareLoadState.Error(err.message ?: "Failed to load shared content")
        }
        if (extraction.payloads.isEmpty()) {
            return@withContext if (extraction.errorMessage != null) {
                ShareLoadState.Error(extraction.errorMessage)
            } else {
                ShareLoadState.Empty
            }
        }
        val folders = runCatching { loadFolders() }.getOrDefault(emptyList())
        val initialTitle = extraction.payloads.firstOrNull()?.defaultTitle ?: "Shared Item"
        ShareLoadState.Ready(
            payloads = extraction.payloads,
            initialTitle = initialTitle,
            folders = folders,
        )
    }
}

class ShareReceiverActivity : ComponentActivity() {

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()

        setContent {
            TypicaAppTheme(resolvedTheme = null) {
                val colors = LocalTypicaColors.current
                val scope = rememberCoroutineScope()
                val dbPath = remember { File(filesDir, "typica.db").absolutePath }
                val blobsDir = remember { File(filesDir, "blobs").absolutePath }
                var loadState by remember { mutableStateOf<ShareLoadState>(ShareLoadState.Loading) }

                LaunchedEffect(intent) {
                    loadState = ShareLoadState.Loading
                    loadState = ShareIntentLoader.load(
                        ioDispatcher = Dispatchers.IO,
                        extract = { extractPayloadsFromIntent(intent) },
                        loadFolders = {
                            TypicaRepository.open(dbPath, blobsDir).use { it.listFolders() }
                        },
                    )
                }

                Scaffold(
                    modifier = Modifier
                        .fillMaxSize()
                        .background(colors.bgPrimary),
                ) { padding ->
                    Column(
                        modifier = Modifier
                            .fillMaxSize()
                            .padding(padding)
                            .verticalScroll(rememberScrollState())
                            .padding(20.dp),
                        verticalArrangement = Arrangement.spacedBy(12.dp),
                    ) {
                        Text(
                            text = "Save to Typica",
                            style = MaterialTheme.typography.headlineSmall,
                            fontWeight = FontWeight.SemiBold,
                            color = colors.fgPrimary,
                        )

                        when (val state = loadState) {
                            ShareLoadState.Loading -> {
                                Row(
                                    modifier = Modifier.fillMaxWidth(),
                                    horizontalArrangement = Arrangement.spacedBy(12.dp),
                                    verticalAlignment = Alignment.CenterVertically,
                                ) {
                                    CircularProgressIndicator(color = colors.accent)
                                    Text(
                                        text = "Loading shared content...",
                                        style = MaterialTheme.typography.bodyMedium,
                                        color = colors.fgSecondary,
                                    )
                                }
                                OutlinedButton(onClick = { finish() }) {
                                    Text("Cancel")
                                }
                            }

                            ShareLoadState.Empty -> {
                                Text(
                                    text = "No supported text, URL, or media payload found in share intent.",
                                    style = MaterialTheme.typography.bodyMedium,
                                    color = colors.error,
                                )
                                OutlinedButton(onClick = { finish() }) {
                                    Text("Close")
                                }
                            }

                            is ShareLoadState.Error -> {
                                Text(
                                    text = state.message,
                                    style = MaterialTheme.typography.bodyMedium,
                                    color = colors.error,
                                )
                                OutlinedButton(onClick = { finish() }) {
                                    Text("Close")
                                }
                            }

                            is ShareLoadState.Ready -> {
                                val initialPayloads = state.payloads
                                val folders = state.folders
                                var titleOverride by remember(state) { mutableStateOf(state.initialTitle) }
                                var selectedFolderId by remember(state) { mutableStateOf<String?>(null) }
                                var tagsInput by remember(state) { mutableStateOf("") }
                                var isSaving by remember(state) { mutableStateOf(false) }
                                var errorMessage by remember(state) { mutableStateOf<String?>(null) }

                                Surface(
                                    color = colors.bgSecondary,
                                    shape = RoundedCornerShape(10.dp),
                                    modifier = Modifier.fillMaxWidth(),
                                ) {
                                    Column(
                                        modifier = Modifier.padding(12.dp),
                                        verticalArrangement = Arrangement.spacedBy(4.dp),
                                    ) {
                                        Text(
                                            text = "${initialPayloads.size} item(s) ready · Kinds: ${initialPayloads.joinToString { it.previewKind.name.lowercase() }}",
                                            style = MaterialTheme.typography.labelMedium,
                                            color = colors.accent,
                                        )
                                        initialPayloads.take(3).forEach { payload ->
                                            Text(
                                                text = payload.defaultTitle,
                                                style = MaterialTheme.typography.bodySmall,
                                                color = colors.fgSecondary,
                                            )
                                        }
                                    }
                                }

                                OutlinedTextField(
                                    value = titleOverride,
                                    onValueChange = { titleOverride = it },
                                    label = { Text("Title") },
                                    singleLine = true,
                                    modifier = Modifier.fillMaxWidth(),
                                )

                                if (folders.isNotEmpty()) {
                                    Text(
                                        text = "Destination Folder",
                                        style = MaterialTheme.typography.labelSmall,
                                        color = colors.fgMuted,
                                    )
                                    Row(
                                        modifier = Modifier
                                            .fillMaxWidth()
                                            .horizontalScroll(rememberScrollState()),
                                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                                    ) {
                                        FilterChip(
                                            selected = selectedFolderId == null,
                                            onClick = { selectedFolderId = null },
                                            label = { Text("Inbox") },
                                        )
                                        folders.forEach { folder ->
                                            FilterChip(
                                                selected = selectedFolderId == folder.id,
                                                onClick = { selectedFolderId = folder.id },
                                                label = { Text(folder.name) },
                                            )
                                        }
                                    }
                                }

                                OutlinedTextField(
                                    value = tagsInput,
                                    onValueChange = { tagsInput = it },
                                    label = { Text("Tags (comma separated)") },
                                    singleLine = true,
                                    modifier = Modifier.fillMaxWidth(),
                                )

                                errorMessage?.let { err ->
                                    Text(
                                        text = err,
                                        style = MaterialTheme.typography.bodySmall,
                                        color = colors.error,
                                    )
                                }

                                Spacer(modifier = Modifier.height(4.dp))

                                Row(
                                    modifier = Modifier.fillMaxWidth(),
                                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                                ) {
                                    OutlinedButton(
                                        enabled = !isSaving,
                                        onClick = { finish() },
                                        modifier = Modifier.weight(1f),
                                    ) {
                                        Text("Cancel")
                                    }
                                    Button(
                                        enabled = !isSaving,
                                        onClick = {
                                            isSaving = true
                                            errorMessage = null
                                            val tags = tagsInput.split(",")
                                                .map { it.trim() }
                                                .filter { it.isNotEmpty() }
                                            scope.launch {
                                                val outcome = withContext(Dispatchers.IO) {
                                                    runCatching {
                                                        TypicaRepository.open(dbPath, blobsDir).use { repo ->
                                                            val coordinator = ShareIngestionCoordinator(repo, filesDir)
                                                            val results = coordinator.ingestAll(
                                                                payloads = initialPayloads,
                                                                titleOverride = titleOverride,
                                                                folderId = selectedFolderId,
                                                                tagNames = tags,
                                                            )
                                                            if (results.any { it.stagedBlob != null }) {
                                                                ShareUploadWorker.enqueue(applicationContext)
                                                            }
                                                        }
                                                    }
                                                }
                                                isSaving = false
                                                outcome.fold(
                                                    onSuccess = { finish() },
                                                    onFailure = { err ->
                                                        errorMessage = err.message ?: "Failed to save shared content"
                                                    },
                                                )
                                            }
                                        },
                                        modifier = Modifier.weight(1f),
                                    ) {
                                        Text(if (isSaving) "Saving..." else "Save to Typica")
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    private fun extractPayloadsFromIntent(intent: Intent?): ShareExtractionOutcome {
        if (intent == null) return ShareExtractionOutcome(emptyList())
        val action = intent.action
        val subject = intent.getStringExtra(Intent.EXTRA_SUBJECT)
            ?: intent.getStringExtra(Intent.EXTRA_TITLE)
        val sharedText = intent.getStringExtra(Intent.EXTRA_TEXT)

        val uris = mutableListOf<Uri>()
        if (action == Intent.ACTION_SEND) {
            val single = parcelableStream(intent)
            if (single != null) {
                uris.add(single)
            }
        } else if (action == Intent.ACTION_SEND_MULTIPLE) {
            uris.addAll(parcelableStreamList(intent))
        }

        if (uris.isEmpty() && intent.clipData != null) {
            val clip = intent.clipData!!
            for (i in 0 until clip.itemCount) {
                clip.getItemAt(i).uri?.let { uris.add(it) }
            }
        }

        val attachments = uris.map { uri ->
            ShareStreamAttachment(
                mimeType = runCatching { contentResolver.getType(uri) }.getOrNull(),
                displayName = queryDisplayName(uri),
                readBytes = { readBytesCapped(uri, 64 * 1024 * 1024) },
            )
        }
        return ShareIntentLoader.extractPayloads(
            ShareIntentSnapshot(
                action = action,
                subject = subject,
                sharedText = sharedText,
                intentMimeType = intent.type,
                attachments = attachments,
            )
        )
    }

    private fun queryDisplayName(uri: Uri): String? {
        return runCatching {
            contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { cursor ->
                if (cursor.moveToFirst()) {
                    val idx = cursor.getColumnIndex(OpenableColumns.DISPLAY_NAME)
                    if (idx >= 0) cursor.getString(idx) else null
                } else {
                    null
                }
            }
        }.getOrNull() ?: uri.lastPathSegment
    }

    private fun readBytesCapped(uri: Uri, maxBytes: Int): ByteArray? {
        return contentResolver.openInputStream(uri)?.use { input ->
            val out = ByteArrayOutputStream()
            val buf = ByteArray(16 * 1024)
            var total = 0
            while (true) {
                val read = input.read(buf)
                if (read <= 0) break
                total += read
                if (total > maxBytes) {
                    throw IllegalArgumentException("Shared file exceeds 64 MB staging limit")
                }
                out.write(buf, 0, read)
            }
            out.toByteArray()
        }
    }

    @Suppress("DEPRECATION")
    private fun parcelableStream(intent: Intent): Uri? {
        return if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            intent.getParcelableExtra(Intent.EXTRA_STREAM, Uri::class.java)
        } else {
            intent.getParcelableExtra(Intent.EXTRA_STREAM)
        }
    }

    @Suppress("DEPRECATION")
    private fun parcelableStreamList(intent: Intent): List<Uri> {
        return if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            intent.getParcelableArrayListExtra(Intent.EXTRA_STREAM, Uri::class.java).orEmpty()
        } else {
            intent.getParcelableArrayListExtra<Uri>(Intent.EXTRA_STREAM).orEmpty()
        }
    }
}
