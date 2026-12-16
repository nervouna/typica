package io.damao.typica.share

import android.content.Context
import androidx.work.BackoffPolicy
import androidx.work.Constraints
import androidx.work.CoroutineWorker
import androidx.work.ExistingWorkPolicy
import androidx.work.NetworkType
import androidx.work.OneTimeWorkRequestBuilder
import androidx.work.WorkManager
import androidx.work.WorkerParameters
import androidx.work.workDataOf
import io.damao.typica.data.TypicaRepository
import java.io.File
import java.util.concurrent.TimeUnit

object ShareUploadAuthRegistry {
    @Volatile
    var syncEndpointProvider: (() -> String?)? = null

    @Volatile
    var bearerTokenProvider: (() -> String?)? = null
}

class ShareUploadWorker(
    appContext: Context,
    workerParams: WorkerParameters,
) : CoroutineWorker(appContext, workerParams) {

    override suspend fun doWork(): Result {
        val rawEndpoint = inputData.getString(KEY_ENDPOINT_URL)
            ?: ShareUploadAuthRegistry.syncEndpointProvider?.invoke()
            ?: return Result.success()

        val normalized = EndpointValidator.normalizedEndpointUrl(rawEndpoint)
            ?: return Result.failure()

        val token = ShareUploadAuthRegistry.bearerTokenProvider?.invoke()?.takeIf { it.isNotBlank() }
            ?: return Result.success()

        val dbPath = File(applicationContext.filesDir, "typica.db").absolutePath
        val blobsDir = File(applicationContext.filesDir, "blobs").absolutePath

        return try {
            TypicaRepository.open(dbPath, blobsDir).use { repo ->
                val ingestion = ShareIngestionCoordinator(repo, applicationContext.filesDir)
                val uploader = ShareBlobUploadCoordinator(ingestion)
                uploader.flushBlobsAndSyncRepository(
                    repository = repo,
                    endpointUrl = normalized.toString(),
                    bearerToken = token,
                )
            }
            Result.success()
        } catch (_: IllegalArgumentException) {
            Result.failure()
        } catch (_: Throwable) {
            Result.retry()
        }
    }

    companion object {
        const val KEY_ENDPOINT_URL = "endpoint_url"
        private const val UNIQUE_WORK_NAME = "typica_share_blob_before_sync"

        fun enqueue(context: Context, endpointUrl: String? = null) {
            val validated = endpointUrl?.let { EndpointValidator.normalizedEndpointUrl(it)?.toString() }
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
