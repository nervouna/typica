package io.damao.typica.share

import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.Base64
import androidx.work.BackoffPolicy
import androidx.work.Constraints
import androidx.work.CoroutineWorker
import androidx.work.ExistingWorkPolicy
import androidx.work.ListenableWorker
import androidx.work.NetworkType
import androidx.work.OneTimeWorkRequestBuilder
import androidx.work.WorkManager
import androidx.work.WorkerParameters
import androidx.work.workDataOf
import io.damao.typica.data.TypicaRepository
import java.io.File
import java.security.KeyStore
import java.util.concurrent.TimeUnit
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

interface SyncCredentialSource {
    fun getSyncEndpoint(): String?
    fun getBearerToken(): String?
}

class SharedPreferencesSyncCredentialStore(
    context: Context,
) : SyncCredentialSource {
    private val appContext = context.applicationContext
    private val endpointPrefs = appContext.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
    private val secretPrefs = appContext.getSharedPreferences(SECRETS_PREFS_NAME, Context.MODE_PRIVATE)

    override fun getSyncEndpoint(): String? {
        val raw = endpointPrefs.getString(KEY_SYNC_ENDPOINT, null)?.takeIf { it.isNotBlank() } ?: return null
        return EndpointValidator.normalizedEndpointUrl(raw)?.toString()
    }

    override fun getBearerToken(): String? {
        val encoded = secretPrefs.getString(KEY_BEARER_TOKEN_ENC, null)?.takeIf { it.isNotBlank() } ?: return null
        return runCatching { decryptToken(encoded) }.getOrNull()?.takeIf { it.isNotBlank() }
    }

    fun saveSyncEndpoint(endpointUrl: String?) {
        val normalized = endpointUrl?.let { EndpointValidator.normalizedEndpointUrl(it)?.toString() }
        endpointPrefs.edit().apply {
            if (normalized == null) remove(KEY_SYNC_ENDPOINT) else putString(KEY_SYNC_ENDPOINT, normalized)
        }.apply()
    }

    fun saveBearerToken(token: String?) {
        val clean = token?.takeIf { it.isNotBlank() }
        if (clean == null) {
            secretPrefs.edit().remove(KEY_BEARER_TOKEN_ENC).apply()
            return
        }
        val encrypted = encryptToken(clean)
        secretPrefs.edit().putString(KEY_BEARER_TOKEN_ENC, encrypted).apply()
    }

    fun clear() {
        endpointPrefs.edit().remove(KEY_SYNC_ENDPOINT).apply()
        secretPrefs.edit().remove(KEY_BEARER_TOKEN_ENC).apply()
    }

    private fun encryptToken(plaintext: String): String {
        val key = getOrCreateSecretKey()
        val cipher = Cipher.getInstance(TRANSFORMATION)
        cipher.init(Cipher.ENCRYPT_MODE, key)
        val iv = cipher.iv
        val ciphertext = cipher.doFinal(plaintext.toByteArray(Charsets.UTF_8))
        val packed = ByteArray(1 + iv.size + ciphertext.size)
        packed[0] = iv.size.toByte()
        System.arraycopy(iv, 0, packed, 1, iv.size)
        System.arraycopy(ciphertext, 0, packed, 1 + iv.size, ciphertext.size)
        return Base64.encodeToString(packed, Base64.NO_WRAP)
    }

    private fun decryptToken(encoded: String): String? {
        val packed = Base64.decode(encoded, Base64.NO_WRAP)
        if (packed.size < 2) return null
        val ivLen = packed[0].toInt() and 0xFF
        if (ivLen == 0 || packed.size <= 1 + ivLen) return null
        val iv = packed.copyOfRange(1, 1 + ivLen)
        val ciphertext = packed.copyOfRange(1 + ivLen, packed.size)
        val key = getExistingSecretKey() ?: return null
        val cipher = Cipher.getInstance(TRANSFORMATION)
        cipher.init(Cipher.DECRYPT_MODE, key, GCMParameterSpec(GCM_TAG_BITS, iv))
        val plain = cipher.doFinal(ciphertext)
        return String(plain, Charsets.UTF_8)
    }

    private fun getExistingSecretKey(): SecretKey? {
        val ks = KeyStore.getInstance(ANDROID_KEYSTORE).apply { load(null) }
        return ks.getKey(KEYSTORE_ALIAS, null) as? SecretKey
    }

    private fun getOrCreateSecretKey(): SecretKey {
        getExistingSecretKey()?.let { return it }
        val generator = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, ANDROID_KEYSTORE)
        generator.init(
            KeyGenParameterSpec.Builder(
                KEYSTORE_ALIAS,
                KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT,
            )
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .setKeySize(256)
                .build()
        )
        return generator.generateKey()
    }

    companion object {
        private const val PREFS_NAME = "typica_sync_prefs"
        private const val SECRETS_PREFS_NAME = "typica_sync_secrets"
        private const val KEY_SYNC_ENDPOINT = "sync_endpoint"
        private const val KEY_BEARER_TOKEN_ENC = "bearer_token_enc"
        private const val ANDROID_KEYSTORE = "AndroidKeyStore"
        private const val KEYSTORE_ALIAS = "typica_sync_bearer_key"
        private const val TRANSFORMATION = "AES/GCM/NoPadding"
        private const val GCM_TAG_BITS = 128
    }
}

internal class RegistryBackedSyncCredentialSource(
    private val persisted: SyncCredentialSource,
) : SyncCredentialSource {
    override fun getSyncEndpoint(): String? {
        return ShareUploadAuthRegistry.syncEndpointProvider?.invoke()?.takeIf { it.isNotBlank() }
            ?: persisted.getSyncEndpoint()?.takeIf { it.isNotBlank() }
    }

    override fun getBearerToken(): String? {
        return ShareUploadAuthRegistry.bearerTokenProvider?.invoke()?.takeIf { it.isNotBlank() }
            ?: persisted.getBearerToken()?.takeIf { it.isNotBlank() }
    }
}

object ShareUploadAuthRegistry {
    @Volatile
    var syncEndpointProvider: (() -> String?)? = null

    @Volatile
    var bearerTokenProvider: (() -> String?)? = null

    fun persistCredentials(context: Context, endpointUrl: String?, bearerToken: String?) {
        val store = SharedPreferencesSyncCredentialStore(context)
        store.saveSyncEndpoint(endpointUrl)
        store.saveBearerToken(bearerToken)
    }

    fun clearPersistedCredentials(context: Context) {
        SharedPreferencesSyncCredentialStore(context).clear()
    }
}

internal class ShareUploadRunner(
    private val dbPath: String,
    private val blobsDir: String,
    private val storageBaseDir: File,
    private val credentialSource: SyncCredentialSource,
    private val transport: ShareBlobUploadTransport = HttpUrlConnectionShareTransport(),
    private val endpointOverride: String? = null,
    private val syncHandler: (suspend (TypicaRepository, String, String) -> Unit)? = null,
) {
    suspend fun run(): ListenableWorker.Result {
        return try {
            TypicaRepository.open(dbPath, blobsDir).use { repo ->
                val ingestion = ShareIngestionCoordinator(repo, storageBaseDir)
                val hasPendingWork = ingestion.pendingStagedBlobs().isNotEmpty() || repo.outboxPendingCount() > 0uL

                val rawEndpoint = endpointOverride?.takeIf { it.isNotBlank() }
                    ?: credentialSource.getSyncEndpoint()?.takeIf { it.isNotBlank() }
                    ?: repo.getPersistedSyncEndpoint()?.takeIf { it.isNotBlank() }

                if (rawEndpoint == null) {
                    return if (hasPendingWork) ListenableWorker.Result.retry() else ListenableWorker.Result.success()
                }

                val normalized = EndpointValidator.normalizedEndpointUrl(rawEndpoint)
                    ?: return ListenableWorker.Result.failure()

                val token = credentialSource.getBearerToken()?.takeIf { it.isNotBlank() }
                if (token == null) {
                    return if (hasPendingWork) ListenableWorker.Result.retry() else ListenableWorker.Result.success()
                }

                val uploader = ShareBlobUploadCoordinator(ingestion, transport)
                val syncFn = syncHandler
                if (syncFn != null) {
                    uploader.flushBlobsAndSync(
                        endpointUrl = normalized.toString(),
                        bearerToken = token,
                        onSync = { syncFn(repo, normalized.toString(), token) },
                    )
                } else {
                    uploader.flushBlobsAndSyncRepository(
                        repository = repo,
                        endpointUrl = normalized.toString(),
                        bearerToken = token,
                    )
                }
                ListenableWorker.Result.success()
            }
        } catch (_: IllegalArgumentException) {
            ListenableWorker.Result.failure()
        } catch (_: Throwable) {
            ListenableWorker.Result.retry()
        }
    }
}

class ShareUploadWorker(
    appContext: Context,
    workerParams: WorkerParameters,
) : CoroutineWorker(appContext, workerParams) {

    override suspend fun doWork(): Result {
        val dbPath = File(applicationContext.filesDir, "typica.db").absolutePath
        val blobsDir = File(applicationContext.filesDir, "blobs").absolutePath
        val persisted = SharedPreferencesSyncCredentialStore(applicationContext)
        val runner = ShareUploadRunner(
            dbPath = dbPath,
            blobsDir = blobsDir,
            storageBaseDir = applicationContext.filesDir,
            credentialSource = RegistryBackedSyncCredentialSource(persisted),
            endpointOverride = inputData.getString(KEY_ENDPOINT_URL),
        )
        return runner.run()
    }

    companion object {
        const val KEY_ENDPOINT_URL = "endpoint_url"
        private const val UNIQUE_WORK_NAME = "typica_share_blob_before_sync"

        fun enqueue(context: Context, endpointUrl: String? = null) {
            val validated = endpointUrl?.let { EndpointValidator.normalizedEndpointUrl(it)?.toString() }
            if (validated != null) {
                SharedPreferencesSyncCredentialStore(context).saveSyncEndpoint(validated)
            }
            val constraints = Constraints.Builder()
                .setRequiredNetworkType(NetworkType.CONNECTED)
                .build()
            val requestBuilder = OneTimeWorkRequestBuilder<ShareUploadWorker>()
                .setConstraints(constraints)
                .setBackoffCriteria(BackoffPolicy.EXPONENTIAL, 15, TimeUnit.SECONDS)
            if (validated != null) {
                requestBuilder.setInputData(workDataOf(KEY_ENDPOINT_URL to validated))
            }
            WorkManager.getInstance(context).enqueueUniqueWork(
                UNIQUE_WORK_NAME,
                ExistingWorkPolicy.APPEND_OR_REPLACE,
                requestBuilder.build(),
            )
        }
    }
}
