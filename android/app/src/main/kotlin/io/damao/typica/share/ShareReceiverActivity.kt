package io.damao.typica.share

import android.content.Intent
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.provider.OpenableColumns
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Fingerprint
import androidx.compose.material.icons.filled.Lock
import androidx.compose.material3.Button
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.FilterChip
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.fragment.app.FragmentActivity
import io.damao.typica.auth.AndroidBiometricAuthenticator
import io.damao.typica.auth.LocalPinGate
import io.damao.typica.auth.PinLockoutException
import io.damao.typica.auth.PinRateLimitStore
import io.damao.typica.auth.SharedPreferencesAuthMetadataStore
import io.damao.typica.auth.SharedPreferencesPinRateLimitStore
import io.damao.typica.auth.TypicaAuthStore
import io.damao.typica.auth.TypicaBiometricEvaluating
import io.damao.typica.data.TypicaRepository
import io.damao.typica.ui.theme.LocalTypicaColors
import io.damao.typica.ui.theme.TypicaAppTheme
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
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
    data class Locked(
        val failedAttempts: Int = 0,
        val lockoutRemainingSeconds: Int = 0,
        val canUseBiometrics: Boolean = false,
        val errorMessage: String? = null,
    ) : ShareLoadState
    data class Ready(
        val payloads: List<ShareIngestionPayload>,
        val initialTitle: String,
        val folders: List<FfiFolder>,
    ) : ShareLoadState
    data object Empty : ShareLoadState
    data class Error(val message: String) : ShareLoadState
}

interface ShareWorkspaceAccess {
    fun isPinConfigured(): Boolean
    fun pinFailedAttempts(): Int
    fun pinLockoutRemainingSeconds(): Int
    fun verifyLocalPin(pin: String): Boolean
    fun resetPinRateLimit()
    fun listFolders(): List<FfiFolder>
    fun savePayloads(
        payloads: List<ShareIngestionPayload>,
        titleOverride: String?,
        folderId: String?,
        tagNames: List<String>,
    ): List<ShareIngestionResult>
}

class RepositoryShareWorkspaceAccess(
    private val dbPath: String,
    private val blobsDir: String,
    private val storageBaseDir: File,
    private val pinRateLimitStore: PinRateLimitStore,
    private val nowMs: () -> Long = { System.currentTimeMillis() },
) : ShareWorkspaceAccess {
    override fun isPinConfigured(): Boolean {
        if (!File(dbPath).exists()) {
            return false
        }
        return TypicaRepository.open(
            dbPath = dbPath,
            blobsDir = blobsDir,
            pinRateLimitStore = pinRateLimitStore,
            nowMs = nowMs,
        ).use { it.loadColdStartSnapshot(1u).snapshot.pinConfigured }
    }

    override fun pinFailedAttempts(): Int {
        return LocalPinGate(
            workspaceIdentifier = dbPath,
            rateLimitStore = pinRateLimitStore,
            nowMs = nowMs,
        ).failedAttempts()
    }

    override fun pinLockoutRemainingSeconds(): Int {
        return LocalPinGate(
            workspaceIdentifier = dbPath,
            rateLimitStore = pinRateLimitStore,
            nowMs = nowMs,
        ).lockoutRemainingSeconds()
    }

    override fun verifyLocalPin(pin: String): Boolean {
        LocalPinGate(
            workspaceIdentifier = dbPath,
            rateLimitStore = pinRateLimitStore,
            nowMs = nowMs,
        ).ensureNotLockedOut()
        return TypicaRepository.open(
            dbPath = dbPath,
            blobsDir = blobsDir,
            pinRateLimitStore = pinRateLimitStore,
            nowMs = nowMs,
        ).use { it.verifyLocalPin(pin) }
    }

    override fun resetPinRateLimit() {
        LocalPinGate(
            workspaceIdentifier = dbPath,
            rateLimitStore = pinRateLimitStore,
            nowMs = nowMs,
        ).reset()
    }

    override fun listFolders(): List<FfiFolder> {
        return TypicaRepository.open(
            dbPath = dbPath,
            blobsDir = blobsDir,
            pinRateLimitStore = pinRateLimitStore,
            nowMs = nowMs,
        ).use { it.listFolders() }
    }

    override fun savePayloads(
        payloads: List<ShareIngestionPayload>,
        titleOverride: String?,
        folderId: String?,
        tagNames: List<String>,
    ): List<ShareIngestionResult> {
        return TypicaRepository.open(
            dbPath = dbPath,
            blobsDir = blobsDir,
            pinRateLimitStore = pinRateLimitStore,
            nowMs = nowMs,
        ).use { repo ->
            val coordinator = ShareIngestionCoordinator(repo, storageBaseDir)
            coordinator.ingestAll(
                payloads = payloads,
                titleOverride = titleOverride,
                folderId = folderId,
                tagNames = tagNames,
            )
        }
    }
}

class SharePinGate(
    private val workspace: ShareWorkspaceAccess,
    private val biometrics: TypicaBiometricEvaluating? = null,
    private val biometricAppUnlockEnabled: Boolean = true,
    private val ioDispatcher: CoroutineDispatcher = Dispatchers.IO,
) {
    @Volatile
    var isUnlocked: Boolean = false
        private set

    private val lockMutex = Any()

    private fun canUseBiometrics(): Boolean {
        return biometricAppUnlockEnabled && biometrics?.canEvaluateBiometrics() == true
    }

    private fun lockedState(errorMessage: String? = null): ShareLoadState.Locked {
        return ShareLoadState.Locked(
            failedAttempts = workspace.pinFailedAttempts(),
            lockoutRemainingSeconds = workspace.pinLockoutRemainingSeconds(),
            canUseBiometrics = canUseBiometrics(),
            errorMessage = errorMessage,
        )
    }

    private fun checkGateBlocking(): ShareLoadState.Locked? {
        synchronized(lockMutex) {
            if (isUnlocked) {
                return null
            }
            if (!workspace.isPinConfigured()) {
                isUnlocked = true
                return null
            }
            return lockedState()
        }
    }

    suspend fun load(
        extract: () -> ShareExtractionOutcome,
    ): ShareLoadState {
        return ShareIntentLoader.load(
            ioDispatcher = ioDispatcher,
            checkGate = { checkGateBlocking() },
            extract = extract,
            loadFolders = {
                synchronized(lockMutex) {
                    check(isUnlocked) { "Workspace PIN verification required before listing folders" }
                    workspace.listFolders()
                }
            },
        )
    }

    suspend fun unlockWithPin(pin: String): ShareLoadState.Locked? = withContext(ioDispatcher) {
        synchronized(lockMutex) {
            if (isUnlocked || !workspace.isPinConfigured()) {
                isUnlocked = true
                return@withContext null
            }
            try {
                val verified = workspace.verifyLocalPin(pin)
                if (verified) {
                    isUnlocked = true
                    null
                } else {
                    val attempts = workspace.pinFailedAttempts()
                    val remaining = workspace.pinLockoutRemainingSeconds()
                    val message = if (remaining > 0) {
                        val unit = if (remaining == 1) "second" else "seconds"
                        "Incorrect PIN. Too many failed attempts. Try again in $remaining $unit."
                    } else {
                        "Incorrect PIN ($attempts failed attempt${if (attempts == 1) "" else "s"})."
                    }
                    ShareLoadState.Locked(
                        failedAttempts = attempts,
                        lockoutRemainingSeconds = remaining,
                        canUseBiometrics = canUseBiometrics(),
                        errorMessage = message,
                    )
                }
            } catch (err: PinLockoutException) {
                ShareLoadState.Locked(
                    failedAttempts = workspace.pinFailedAttempts(),
                    lockoutRemainingSeconds = err.remainingSeconds,
                    canUseBiometrics = canUseBiometrics(),
                    errorMessage = err.message,
                )
            } catch (err: Throwable) {
                lockedState(errorMessage = err.message ?: "PIN unlock failed")
            }
        }
    }

    suspend fun unlockWithBiometrics(): ShareLoadState.Locked? {
        val needsAuth = withContext(ioDispatcher) {
            synchronized(lockMutex) {
                if (isUnlocked) {
                    false
                } else if (!workspace.isPinConfigured()) {
                    isUnlocked = true
                    false
                } else {
                    true
                }
            }
        }
        if (!needsAuth) {
            return null
        }
        val evaluator = biometrics
        if (!biometricAppUnlockEnabled || evaluator == null || !evaluator.canEvaluateBiometrics()) {
            return withContext(ioDispatcher) {
                lockedState(errorMessage = "Biometric authentication is unavailable.")
            }
        }
        return try {
            val passed = evaluator.evaluateBiometrics(
                title = "Unlock Typica",
                subtitle = "Authenticate to access folders and save shared content",
            )
            if (!passed) {
                withContext(ioDispatcher) { lockedState(errorMessage = null) }
            } else {
                withContext(ioDispatcher) {
                    synchronized(lockMutex) {
                        workspace.resetPinRateLimit()
                        isUnlocked = true
                    }
                }
                null
            }
        } catch (err: Throwable) {
            withContext(ioDispatcher) {
                lockedState(errorMessage = err.message ?: "Biometric unlock failed")
            }
        }
    }

    suspend fun savePayloads(
        payloads: List<ShareIngestionPayload>,
        titleOverride: String?,
        folderId: String?,
        tagNames: List<String>,
    ): List<ShareIngestionResult> = withContext(ioDispatcher) {
        synchronized(lockMutex) {
            if (!isUnlocked && !workspace.isPinConfigured()) {
                isUnlocked = true
            }
            check(isUnlocked) { "Workspace PIN verification required before saving shared content" }
            workspace.savePayloads(
                payloads = payloads,
                titleOverride = titleOverride,
                folderId = folderId,
                tagNames = tagNames,
            )
        }
    }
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
        checkGate: () -> ShareLoadState.Locked? = { null },
        extract: () -> ShareExtractionOutcome,
        loadFolders: () -> List<FfiFolder>,
    ): ShareLoadState = withContext(ioDispatcher) {
        val lockedState = runCatching { checkGate() }.getOrElse { err ->
            return@withContext ShareLoadState.Error(err.message ?: "Failed to verify workspace lock state")
        }
        if (lockedState != null) {
            return@withContext lockedState
        }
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

class ShareReceiverActivity : FragmentActivity() {
    private var activeIntent by mutableStateOf<Intent?>(null)

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        activeIntent = intent
        enableEdgeToEdge()

        setContent {
            TypicaAppTheme(resolvedTheme = null) {
                val colors = LocalTypicaColors.current
                val scope = rememberCoroutineScope()
                val dbPath = remember { File(filesDir, "typica.db").absolutePath }
                val blobsDir = remember { File(filesDir, "blobs").absolutePath }
                val pinGate = remember {
                    val metadataStore = SharedPreferencesAuthMetadataStore(applicationContext)
                    val rateLimitStore = SharedPreferencesPinRateLimitStore(applicationContext)
                    val biometrics = AndroidBiometricAuthenticator(
                        context = applicationContext,
                        activityProvider = {
                            if (isFinishing || isDestroyed) null else this@ShareReceiverActivity
                        },
                    )
                    SharePinGate(
                        workspace = RepositoryShareWorkspaceAccess(
                            dbPath = dbPath,
                            blobsDir = blobsDir,
                            storageBaseDir = filesDir,
                            pinRateLimitStore = rateLimitStore,
                        ),
                        biometrics = biometrics,
                        biometricAppUnlockEnabled = TypicaAuthStore.isBiometricAppUnlockEnabled(metadataStore),
                    )
                }
                var loadState by remember { mutableStateOf<ShareLoadState>(ShareLoadState.Loading) }
                var unlockReloadTrigger by remember { mutableIntStateOf(0) }

                LaunchedEffect(activeIntent, unlockReloadTrigger) {
                    val targetIntent = activeIntent
                    loadState = ShareLoadState.Loading
                    loadState = pinGate.load { extractPayloadsFromIntent(targetIntent) }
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

                            is ShareLoadState.Locked -> {
                                ShareLockGateCard(
                                    state = state,
                                    onUnlockWithPin = { pin ->
                                        val nextLocked = pinGate.unlockWithPin(pin)
                                        if (nextLocked == null) {
                                            unlockReloadTrigger += 1
                                        } else {
                                            loadState = nextLocked
                                        }
                                    },
                                    onUnlockWithBiometrics = {
                                        val nextLocked = pinGate.unlockWithBiometrics()
                                        if (nextLocked == null) {
                                            unlockReloadTrigger += 1
                                        } else {
                                            loadState = nextLocked
                                        }
                                    },
                                    onCancel = { finish() },
                                )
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
                                            val label = if (folder.isVault) "[Vault] ${folder.name}" else folder.name
                                            FilterChip(
                                                selected = selectedFolderId == folder.id,
                                                onClick = { selectedFolderId = folder.id },
                                                label = { Text(label) },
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
                                                val outcome = runCatching {
                                                    val results = pinGate.savePayloads(
                                                        payloads = initialPayloads,
                                                        titleOverride = titleOverride,
                                                        folderId = selectedFolderId,
                                                        tagNames = tags,
                                                    )
                                                    if (results.any { it.stagedBlob != null }) {
                                                        ShareUploadWorker.enqueue(applicationContext)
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

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        activeIntent = intent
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

@Composable
private fun ShareLockGateCard(
    state: ShareLoadState.Locked,
    onUnlockWithPin: suspend (String) -> Unit,
    onUnlockWithBiometrics: suspend () -> Unit,
    onCancel: () -> Unit,
) {
    val colors = LocalTypicaColors.current
    val scope = rememberCoroutineScope()
    var pinInput by remember { mutableStateOf("") }
    var isVerifying by remember { mutableStateOf(false) }
    var countdownSeconds by remember(state.lockoutRemainingSeconds) {
        mutableIntStateOf(state.lockoutRemainingSeconds)
    }

    LaunchedEffect(state.lockoutRemainingSeconds) {
        countdownSeconds = state.lockoutRemainingSeconds
        while (countdownSeconds > 0) {
            delay(1_000L)
            countdownSeconds = (countdownSeconds - 1).coerceAtLeast(0)
        }
    }

    DisposableEffect(Unit) {
        onDispose {
            pinInput = ""
        }
    }

    val submitPin = {
        if (!isVerifying && pinInput.isNotBlank() && countdownSeconds == 0) {
            val candidate = pinInput
            pinInput = ""
            isVerifying = true
            scope.launch {
                try {
                    onUnlockWithPin(candidate)
                } finally {
                    isVerifying = false
                }
            }
        }
    }

    Surface(
        color = colors.bgElevated,
        shape = RoundedCornerShape(16.dp),
        modifier = Modifier
            .widthIn(max = 400.dp)
            .fillMaxWidth()
            .border(1.dp, colors.border, RoundedCornerShape(16.dp)),
    ) {
        Column(
            modifier = Modifier.padding(20.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Icon(
                imageVector = Icons.Default.Lock,
                contentDescription = "Locked",
                tint = colors.accent,
                modifier = Modifier.size(40.dp),
            )

            Text(
                text = "Typica Locked",
                style = MaterialTheme.typography.titleLarge,
                fontWeight = FontWeight.SemiBold,
                color = colors.fgPrimary,
            )

            Text(
                text = "Enter your local PIN or authenticate with biometrics before accessing folders or saving shared content.",
                style = MaterialTheme.typography.bodySmall,
                color = colors.fgSecondary,
                textAlign = TextAlign.Center,
            )

            OutlinedTextField(
                value = pinInput,
                onValueChange = { pinInput = it },
                label = { Text("Local PIN") },
                singleLine = true,
                enabled = !isVerifying,
                visualTransformation = PasswordVisualTransformation(),
                keyboardOptions = KeyboardOptions(
                    keyboardType = KeyboardType.Password,
                    imeAction = ImeAction.Done,
                ),
                keyboardActions = KeyboardActions(
                    onDone = { submitPin() },
                ),
                modifier = Modifier.fillMaxWidth(),
            )

            val errorText = when {
                countdownSeconds > 0 -> {
                    val unit = if (countdownSeconds == 1) "second" else "seconds"
                    "Too many failed PIN attempts. Try again in $countdownSeconds $unit."
                }
                else -> state.errorMessage
            }

            if (!errorText.isNullOrBlank()) {
                Text(
                    text = errorText,
                    style = MaterialTheme.typography.labelSmall,
                    color = colors.error,
                    textAlign = TextAlign.Center,
                )
            }

            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                OutlinedButton(
                    onClick = onCancel,
                    enabled = !isVerifying,
                ) {
                    Text("Cancel")
                }

                Button(
                    onClick = submitPin,
                    enabled = pinInput.isNotBlank() && countdownSeconds == 0 && !isVerifying,
                    modifier = Modifier.weight(1f),
                ) {
                    Text(if (isVerifying) "Verifying..." else "Unlock")
                }

                if (state.canUseBiometrics) {
                    OutlinedButton(
                        onClick = {
                            if (!isVerifying) {
                                isVerifying = true
                                scope.launch {
                                    try {
                                        onUnlockWithBiometrics()
                                    } finally {
                                        isVerifying = false
                                    }
                                }
                            }
                        },
                        enabled = !isVerifying,
                    ) {
                        Icon(
                            imageVector = Icons.Default.Fingerprint,
                            contentDescription = "Biometrics",
                            modifier = Modifier.size(18.dp),
                        )
                    }
                }
            }
        }
    }
}
