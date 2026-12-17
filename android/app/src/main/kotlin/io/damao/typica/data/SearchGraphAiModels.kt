package io.damao.typica.data

import uniffi.typica_ffi.FfiAiIndexStatusResult
import uniffi.typica_ffi.FfiAiReindexResult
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
