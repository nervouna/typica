package io.damao.typica.data

import uniffi.typica_ffi.FfiAiGlobalPolicy
import uniffi.typica_ffi.FfiAiIndexStatusResult
import uniffi.typica_ffi.FfiAiReindexResult
import uniffi.typica_ffi.FfiException
import uniffi.typica_ffi.FfiGraphSnapshot
import uniffi.typica_ffi.FfiRemoteSearchHit
import uniffi.typica_ffi.FfiSearchHit

enum class SearchMode(val label: String) {
    LOCAL("Local"),
    HYBRID("Hybrid"),
    SEMANTIC("Semantic"),
}

enum class GraphSource(val label: String) {
    LOCAL("Local"),
    REMOTE("Remote"),
}

class VaultIsolationException(message: String) : IllegalStateException(message)

sealed interface ConfigBaseRevisionValidation {
    data object Empty : ConfigBaseRevisionValidation
    data class Valid(val baseRevision: ULong) : ConfigBaseRevisionValidation
    data class Invalid(val errorMessage: String) : ConfigBaseRevisionValidation

    val isValid: Boolean
        get() = this !is Invalid

    val parsedRevision: ULong?
        get() = (this as? Valid)?.baseRevision

    val errorOrNull: String?
        get() = (this as? Invalid)?.errorMessage
}

fun validateConfigBaseRevisionInput(raw: String): ConfigBaseRevisionValidation {
    val trimmed = raw.trim()
    if (trimmed.isEmpty()) {
        return ConfigBaseRevisionValidation.Empty
    }
    if (!trimmed.all { it in '0'..'9' }) {
        return ConfigBaseRevisionValidation.Invalid("Base revision must be a positive integer.")
    }
    val parsed = trimmed.toULongOrNull()
        ?: return ConfigBaseRevisionValidation.Invalid("Base revision exceeds maximum supported revision.")
    if (parsed == 0uL) {
        return ConfigBaseRevisionValidation.Invalid("Base revision must be at least 1.")
    }
    return ConfigBaseRevisionValidation.Valid(parsed)
}

fun canSaveRemoteConfig(
    isAppLocked: Boolean,
    syncConfigured: Boolean,
    isLoadingConfig: Boolean,
    isSavingConfig: Boolean,
    keyInput: String,
    baseRevisionInput: String,
): Boolean {
    if (isAppLocked || !syncConfigured || isLoadingConfig || isSavingConfig) {
        return false
    }
    val trimmedKey = keyInput.trim()
    if (trimmedKey.isEmpty() || trimmedKey.length > TypicaRepository.MAX_CONFIG_KEY_LENGTH) {
        return false
    }
    return validateConfigBaseRevisionInput(baseRevisionInput).isValid
}

fun defaultAiGlobalPolicy(): FfiAiGlobalPolicy {
    return FfiAiGlobalPolicy(
        key = TypicaRepository.AI_GLOBAL_ENABLED_CONFIG_KEY,
        enabled = true,
        configured = false,
        revision = null,
        updatedAt = null,
    )
}

fun unwrapFfiErrorMessage(err: Throwable): String {
    val detail = when (err) {
        is FfiException.Storage -> err.detail
        is FfiException.Crypto -> err.detail
        is FfiException.Format -> err.detail
        is FfiException.Sync -> err.detail
        is FfiException.Auth -> err.detail
        is FfiException.NotFound -> err.detail
        is FfiException.Conflict -> err.detail
        is FfiException.InvalidInput -> err.detail
        is FfiException.VaultLocked -> err.detail
        else -> err.message
    }
    return detail?.takeIf { it.isNotBlank() } ?: (err::class.simpleName ?: "Unknown error")
}

data class WorkspaceSearchResult(
    val modeRequested: SearchMode,
    val modeUsed: String,
    val hits: List<FfiSearchHit>,
    val remoteHitsByItemId: Map<String, FfiRemoteSearchHit> = emptyMap(),
    val total: ULong,
    val degraded: Boolean = false,
    val fellBackToLocal: Boolean = false,
    val fallbackReason: String? = null,
)

data class GraphLoadResult(
    val snapshot: FfiGraphSnapshot,
    val isRemote: Boolean,
    val fellBackToLocal: Boolean = false,
    val fallbackReason: String? = null,
)

data class AiIndexStatusLoadResult(
    val status: FfiAiIndexStatusResult?,
    val excludedByVault: Boolean,
    val offlineFallback: Boolean,
    val message: String? = null,
)

data class AiReindexActionResult(
    val result: FfiAiReindexResult?,
    val excludedByVault: Boolean,
    val offlineFallback: Boolean,
    val message: String? = null,
)
