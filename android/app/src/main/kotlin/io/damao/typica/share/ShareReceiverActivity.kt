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
import androidx.compose.material3.FilterChip
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import io.damao.typica.data.TypicaRepository
import io.damao.typica.ui.theme.LocalTypicaColors
import io.damao.typica.ui.theme.TypicaAppTheme
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.typica_ffi.FfiFolder
import uniffi.typica_ffi.FfiItemKind
import java.io.ByteArrayOutputStream
import java.io.File

class ShareReceiverActivity : ComponentActivity() {

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()

        val initialPayloads = extractPayloadsFromIntent(intent)
        val initialTitle = initialPayloads.firstOrNull()?.defaultTitle ?: "Shared Item"

        val dbPath = File(filesDir, "typica.db").absolutePath
        val blobsDir = File(filesDir, "blobs").absolutePath
        val folders: List<FfiFolder> = runCatching {
            TypicaRepository.open(dbPath, blobsDir).use { it.listFolders() }
        }.getOrDefault(emptyList())

        setContent {
            TypicaAppTheme(resolvedTheme = null) {
                val colors = LocalTypicaColors.current
                val scope = rememberCoroutineScope()
                var titleOverride by remember { mutableStateOf(initialTitle) }
                var selectedFolderId by remember { mutableStateOf<String?>(null) }
                var tagsInput by remember { mutableStateOf("") }
                var isSaving by remember { mutableStateOf(false) }
                var errorMessage by remember { mutableStateOf<String?>(null) }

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

                        if (initialPayloads.isEmpty()) {
                            Text(
                                text = "No supported text, URL, or media payload found in share intent.",
                                style = MaterialTheme.typography.bodyMedium,
                                color = colors.error,
                            )
                            OutlinedButton(onClick = { finish() }) {
                                Text("Close")
                            }
                            return@Column
                        }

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

    private fun extractPayloadsFromIntent(intent: Intent?): List<ShareIngestionPayload> {
        if (intent == null) return emptyList()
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

        val payloads = mutableListOf<ShareIngestionPayload>()
        for (uri in uris) {
            readPayloadFromUri(uri, intent.type, sharedText)?.let { payloads.add(it) }
        }

        if (payloads.isEmpty() && !sharedText.isNullOrBlank()) {
            val soleUrl = SharePayloadClassifier.extractHttpUrlIfSoleLink(sharedText)
            if (soleUrl != null) {
                payloads.add(ShareIngestionPayload.Url(url = soleUrl, title = subject, notes = null))
            } else if (SharePayloadClassifier.looksLikeMarkdown(sharedText) || intent.type == "text/markdown") {
                payloads.add(ShareIngestionPayload.Markdown(body = sharedText, title = subject))
            } else {
                payloads.add(ShareIngestionPayload.Text(body = sharedText, title = subject))
            }
        }

        return payloads
    }

    private fun readPayloadFromUri(
        uri: Uri,
        intentMimeType: String?,
        notes: String?,
    ): ShareIngestionPayload? {
        val mime = contentResolver.getType(uri) ?: intentMimeType ?: "application/octet-stream"
        val filename = queryDisplayName(uri) ?: "shared-file"
        val bytes = readBytesCapped(uri, 64 * 1024 * 1024) ?: return null
        val kind = SharePayloadClassifier.classifyKind(mime, filename)
        return when (kind) {
            FfiItemKind.IMAGE -> ShareIngestionPayload.Image(bytes, filename, mime, notes)
            FfiItemKind.AUDIO -> ShareIngestionPayload.Audio(bytes, filename, mime, notes)
            FfiItemKind.VIDEO -> ShareIngestionPayload.Video(bytes, filename, mime, notes)
            else -> ShareIngestionPayload.FilePayload(bytes, filename, mime, notes)
        }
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
        return runCatching {
            contentResolver.openInputStream(uri)?.use { input ->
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
        }.getOrNull()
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
