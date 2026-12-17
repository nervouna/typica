package io.damao.typica.share

import io.damao.typica.auth.AuthFlowException
import io.damao.typica.auth.TypicaAuthStore
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import uniffi.typica_ffi.FfiEncryptionMode
import uniffi.typica_ffi.FfiItem
import java.net.URI

fun interface ShareClipboardWriter {
    fun copyText(text: String)
}

data class PublicShareUiState(
    val activeItemId: String? = null,
    val isVaultBlocked: Boolean = false,
    val activeShares: List<PublicShareRecord> = emptyList(),
    val isLoading: Boolean = false,
    val isSubmitting: Boolean = false,
    val revokingSlugs: Set<String> = emptySet(),
    val customSlug: String = "",
    val password: String = "",
    val expiryPreset: ShareExpiryPreset = ShareExpiryPreset.NEVER,
    val allowDownload: Boolean = true,
    val statusMessage: String? = null,
    val errorMessage: String? = null,
    val lastCopiedShareUrl: String? = null,
) {
    val isRevokingSlug: String?
        get() = revokingSlugs.minOrNull()
}

class PublicShareController(
    private val apiClient: TypicaShareApiClient = TypicaShareApiClient(),
    private val clipboardWriter: ShareClipboardWriter = ShareClipboardWriter { },
    private val preShareSync: (suspend (FfiItem) -> Unit)? = null,
    private val nowMs: () -> Long = { System.currentTimeMillis() },
) {
    private val stateLock = Any()
    private val _state = MutableStateFlow(PublicShareUiState())
    val state: StateFlow<PublicShareUiState> = _state.asStateFlow()

    private var activeItemId: String? = null
    private var itemEpoch: Long = 0L
    private var loadGeneration: Long = 0L
    private var submitGeneration: Long = 0L
    private val revokeGenerationsBySlug = mutableMapOf<String, Long>()

    fun updateCustomSlug(value: String) {
        synchronized(stateLock) {
            _state.value = _state.value.copy(customSlug = value)
        }
    }

    fun updatePassword(value: String) {
        synchronized(stateLock) {
            _state.value = _state.value.copy(password = value)
        }
    }

    fun updateExpiryPreset(preset: ShareExpiryPreset) {
        synchronized(stateLock) {
            _state.value = _state.value.copy(expiryPreset = preset)
        }
    }

    fun updateAllowDownload(allowDownload: Boolean) {
        synchronized(stateLock) {
            _state.value = _state.value.copy(allowDownload = allowDownload)
        }
    }

    fun resetForItemChange() {
        synchronized(stateLock) {
            itemEpoch += 1L
            loadGeneration += 1L
            submitGeneration += 1L
            revokeGenerationsBySlug.clear()
            activeItemId = null
            _state.value = PublicShareUiState()
        }
    }

    suspend fun loadShares(item: FfiItem, authStore: TypicaAuthStore) {
        val creds = runCatching { resolveCredentials(authStore) }
        loadSharesInternal(
            item = item,
            credentialsProvider = { creds.getOrThrow() },
        )
    }

    suspend fun loadShares(item: FfiItem, endpointUrl: String?, bearerToken: String?) {
        val creds = runCatching { resolveCredentials(endpointUrl, bearerToken) }
        loadSharesInternal(
            item = item,
            credentialsProvider = { creds.getOrThrow() },
        )
    }

    private suspend fun loadSharesInternal(
        item: FfiItem,
        credentialsProvider: () -> Pair<URI, String>,
    ) {
        val ticket = synchronized(stateLock) {
            prepareActiveItemContextLocked(item.id, preserveDraftInputs = false)
            loadGeneration += 1L
            if (item.encryptionMode == FfiEncryptionMode.E2EE_V1) {
                _state.value = _state.value.copy(
                    isVaultBlocked = true,
                    activeShares = emptyList(),
                    isLoading = false,
                    errorMessage = ShareFlowException.VaultItemNotShareable().message,
                )
                return
            }
            val creds = try {
                credentialsProvider()
            } catch (err: Throwable) {
                _state.value = _state.value.copy(
                    isVaultBlocked = false,
                    activeShares = emptyList(),
                    isLoading = false,
                    errorMessage = err.message ?: "Not signed in.",
                )
                return
            }
            _state.value = _state.value.copy(
                isVaultBlocked = false,
                isLoading = true,
                errorMessage = null,
            )
            LoadTicket(
                itemId = item.id,
                epoch = itemEpoch,
                generation = loadGeneration,
                endpoint = creds.first,
                token = creds.second,
            )
        }

        executeLoadShares(
            itemId = ticket.itemId,
            epoch = ticket.epoch,
            generation = ticket.generation,
            endpoint = ticket.endpoint,
            token = ticket.token,
        )
    }

    private suspend fun executeLoadShares(
        itemId: String,
        epoch: Long,
        generation: Long,
        endpoint: URI,
        token: String,
        createdShare: PublicShareRecord? = null,
        revokedSlug: String? = null,
    ) {
        try {
            val allShares = apiClient.listShares(
                endpoint = endpoint,
                token = token,
                itemId = itemId,
            )
            val currentNow = nowMs()
            synchronized(stateLock) {
                if (!isCurrentLoadLocked(itemId, epoch, generation)) {
                    return
                }
                val serverActive = allShares.filter { it.isActive(currentNow) }
                val hasCreatedRecord = createdShare != null && allShares.any { it.slug == createdShare.slug }
                val withCreated = if (createdShare != null && !hasCreatedRecord && createdShare.isActive(currentNow)) {
                    listOf(createdShare) + serverActive
                } else {
                    serverActive
                }
                val reconciled = if (revokedSlug != null) {
                    withCreated.filterNot { it.slug == revokedSlug }
                } else {
                    withCreated
                }
                _state.value = _state.value.copy(
                    activeShares = reconciled,
                    isLoading = false,
                    errorMessage = null,
                )
            }
        } catch (err: CancellationException) {
            synchronized(stateLock) {
                if (isCurrentLoadLocked(itemId, epoch, generation)) {
                    _state.value = _state.value.copy(isLoading = false)
                }
            }
            throw err
        } catch (err: Throwable) {
            synchronized(stateLock) {
                if (!isCurrentLoadLocked(itemId, epoch, generation)) {
                    return
                }
                _state.value = _state.value.copy(
                    isLoading = false,
                    errorMessage = err.message ?: "Failed to load share links.",
                )
            }
        }
    }

    suspend fun createShare(item: FfiItem, authStore: TypicaAuthStore): PublicShareRecord? {
        val creds = runCatching { resolveCredentials(authStore) }
        return createShareInternal(
            item = item,
            credentialsProvider = { creds.getOrThrow() },
        )
    }

    suspend fun createShare(
        item: FfiItem,
        endpointUrl: String?,
        bearerToken: String?,
    ): PublicShareRecord? {
        val creds = runCatching { resolveCredentials(endpointUrl, bearerToken) }
        return createShareInternal(
            item = item,
            credentialsProvider = { creds.getOrThrow() },
        )
    }

    private suspend fun createShareInternal(
        item: FfiItem,
        credentialsProvider: () -> Pair<URI, String>,
    ): PublicShareRecord? {
        val ticket = synchronized(stateLock) {
            prepareActiveItemContextLocked(item.id, preserveDraftInputs = true)
            submitGeneration += 1L
            if (item.encryptionMode == FfiEncryptionMode.E2EE_V1) {
                _state.value = _state.value.copy(
                    isVaultBlocked = true,
                    isSubmitting = false,
                    statusMessage = null,
                    errorMessage = ShareFlowException.VaultItemNotShareable().message,
                )
                return null
            }
            val current = _state.value
            val normalizedRequest = try {
                CreatePublicShareRequest(
                    itemId = item.id,
                    slug = current.customSlug,
                    password = current.password,
                    expiresInSeconds = current.expiryPreset.seconds,
                    allowDownload = current.allowDownload,
                ).normalized()
            } catch (err: Throwable) {
                _state.value = _state.value.copy(
                    isVaultBlocked = false,
                    isSubmitting = false,
                    statusMessage = null,
                    errorMessage = err.message ?: "Invalid share options.",
                )
                return null
            }
            val creds = try {
                credentialsProvider()
            } catch (err: Throwable) {
                _state.value = _state.value.copy(
                    isVaultBlocked = false,
                    isSubmitting = false,
                    statusMessage = null,
                    errorMessage = err.message ?: "Not signed in.",
                )
                return null
            }
            _state.value = _state.value.copy(
                isVaultBlocked = false,
                isSubmitting = true,
                statusMessage = null,
                errorMessage = null,
            )
            SubmitTicket(
                itemId = item.id,
                epoch = itemEpoch,
                generation = submitGeneration,
                endpoint = creds.first,
                token = creds.second,
                request = normalizedRequest,
            )
        }

        return try {
            preShareSync?.invoke(item)
            synchronized(stateLock) {
                if (!isCurrentSubmitLocked(ticket.itemId, ticket.epoch, ticket.generation)) {
                    return null
                }
            }
            val created = apiClient.createShare(
                endpoint = ticket.endpoint,
                token = ticket.token,
                request = ticket.request,
                encryptionMode = item.encryptionMode,
            )
            val refreshTicket = synchronized(stateLock) {
                if (!isCurrentSubmitLocked(ticket.itemId, ticket.epoch, ticket.generation)) {
                    return null
                }
                val wasLoading = _state.value.isLoading
                loadGeneration += 1L
                val updatedShares = listOf(created) + _state.value.activeShares.filterNot { it.slug == created.slug }
                val resolvedUrl = created.resolvedUrl(ticket.endpoint)
                _state.value = _state.value.copy(
                    activeShares = updatedShares,
                    isLoading = wasLoading,
                    isSubmitting = false,
                    customSlug = "",
                    password = "",
                    statusMessage = "Share link created: $resolvedUrl",
                    errorMessage = null,
                )
                if (wasLoading) {
                    LoadTicket(
                        itemId = ticket.itemId,
                        epoch = ticket.epoch,
                        generation = loadGeneration,
                        endpoint = ticket.endpoint,
                        token = ticket.token,
                    )
                } else {
                    null
                }
            }
            if (refreshTicket != null) {
                executeLoadShares(
                    itemId = refreshTicket.itemId,
                    epoch = refreshTicket.epoch,
                    generation = refreshTicket.generation,
                    endpoint = refreshTicket.endpoint,
                    token = refreshTicket.token,
                    createdShare = created,
                )
            }
            created
        } catch (err: CancellationException) {
            synchronized(stateLock) {
                if (isCurrentSubmitLocked(ticket.itemId, ticket.epoch, ticket.generation)) {
                    _state.value = _state.value.copy(isSubmitting = false)
                }
            }
            throw err
        } catch (err: Throwable) {
            synchronized(stateLock) {
                if (!isCurrentSubmitLocked(ticket.itemId, ticket.epoch, ticket.generation)) {
                    return null
                }
                _state.value = _state.value.copy(
                    isSubmitting = false,
                    errorMessage = err.message ?: "Failed to create share link.",
                )
                null
            }
        }
    }

    suspend fun revokeShare(slug: String, authStore: TypicaAuthStore): Boolean {
        val creds = runCatching { resolveCredentials(authStore) }
        return revokeShareInternal(
            slug = slug,
            credentialsProvider = { creds.getOrThrow() },
        )
    }

    suspend fun revokeShare(
        slug: String,
        endpointUrl: String?,
        bearerToken: String?,
    ): Boolean {
        val creds = runCatching { resolveCredentials(endpointUrl, bearerToken) }
        return revokeShareInternal(
            slug = slug,
            credentialsProvider = { creds.getOrThrow() },
        )
    }

    private suspend fun revokeShareInternal(
        slug: String,
        credentialsProvider: () -> Pair<URI, String>,
    ): Boolean {
        val ticket = synchronized(stateLock) {
            val creds = try {
                credentialsProvider()
            } catch (err: Throwable) {
                _state.value = _state.value.copy(
                    statusMessage = null,
                    errorMessage = err.message ?: "Not signed in.",
                )
                return false
            }
            val nextSlugGen = (revokeGenerationsBySlug[slug] ?: 0L) + 1L
            revokeGenerationsBySlug[slug] = nextSlugGen
            _state.value = _state.value.copy(
                revokingSlugs = _state.value.revokingSlugs + slug,
                statusMessage = null,
                errorMessage = null,
            )
            RevokeTicket(
                itemId = activeItemId,
                epoch = itemEpoch,
                slug = slug,
                generation = nextSlugGen,
                endpoint = creds.first,
                token = creds.second,
            )
        }

        return try {
            apiClient.revokeShare(
                endpoint = ticket.endpoint,
                token = ticket.token,
                slug = ticket.slug,
            )
            val refreshTicket = synchronized(stateLock) {
                val isLatestForSlug = itemEpoch == ticket.epoch &&
                    revokeGenerationsBySlug[ticket.slug] == ticket.generation
                if (isLatestForSlug) {
                    _state.value = _state.value.copy(
                        revokingSlugs = _state.value.revokingSlugs - ticket.slug,
                    )
                }
                if (activeItemId != ticket.itemId || !isLatestForSlug) {
                    return false
                }
                val wasLoading = _state.value.isLoading
                loadGeneration += 1L
                val refreshItemId = ticket.itemId
                val shouldRefresh = wasLoading && refreshItemId != null
                _state.value = _state.value.copy(
                    activeShares = _state.value.activeShares.filterNot { it.slug == ticket.slug },
                    isLoading = shouldRefresh,
                    statusMessage = "Revoked share link ${ticket.slug}.",
                    errorMessage = null,
                )
                if (shouldRefresh && refreshItemId != null) {
                    LoadTicket(
                        itemId = refreshItemId,
                        epoch = ticket.epoch,
                        generation = loadGeneration,
                        endpoint = ticket.endpoint,
                        token = ticket.token,
                    )
                } else {
                    null
                }
            }
            if (refreshTicket != null) {
                executeLoadShares(
                    itemId = refreshTicket.itemId,
                    epoch = refreshTicket.epoch,
                    generation = refreshTicket.generation,
                    endpoint = refreshTicket.endpoint,
                    token = refreshTicket.token,
                    revokedSlug = ticket.slug,
                )
            }
            true
        } catch (err: CancellationException) {
            synchronized(stateLock) {
                val isLatestForSlug = itemEpoch == ticket.epoch &&
                    revokeGenerationsBySlug[ticket.slug] == ticket.generation
                if (isLatestForSlug) {
                    _state.value = _state.value.copy(
                        revokingSlugs = _state.value.revokingSlugs - ticket.slug,
                    )
                }
            }
            throw err
        } catch (err: Throwable) {
            synchronized(stateLock) {
                val isLatestForSlug = itemEpoch == ticket.epoch &&
                    revokeGenerationsBySlug[ticket.slug] == ticket.generation
                if (isLatestForSlug) {
                    _state.value = _state.value.copy(
                        revokingSlugs = _state.value.revokingSlugs - ticket.slug,
                    )
                }
                if (activeItemId != ticket.itemId || !isLatestForSlug) {
                    return false
                }
                _state.value = _state.value.copy(
                    errorMessage = err.message ?: "Failed to revoke share link.",
                )
                false
            }
        }
    }

    fun resolvedUrlString(share: PublicShareRecord, authStore: TypicaAuthStore): String {
        val rawEndpoint = authStore.uiState.value.authenticatedEndpointUrl
            ?: authStore.uiState.value.endpointUrl
        return resolvedUrlString(share, rawEndpoint)
    }

    fun resolvedUrlString(share: PublicShareRecord, endpointUrl: String?): String {
        val endpoint = endpointUrl
            ?.let { EndpointValidator.normalizedEndpointUrl(it) }
            ?: return share.shareUrl
        return runCatching { share.resolvedUrl(endpoint) }.getOrDefault(share.shareUrl)
    }

    fun copyShareLink(share: PublicShareRecord, authStore: TypicaAuthStore) {
        recordCopiedShareUrl(resolvedUrlString(share, authStore))
    }

    fun copyShareLink(share: PublicShareRecord, endpointUrl: String?) {
        recordCopiedShareUrl(resolvedUrlString(share, endpointUrl))
    }

    private fun recordCopiedShareUrl(resolvedUrl: String) {
        clipboardWriter.copyText(resolvedUrl)
        synchronized(stateLock) {
            _state.value = _state.value.copy(
                lastCopiedShareUrl = resolvedUrl,
                statusMessage = "Copied share link: $resolvedUrl",
                errorMessage = null,
            )
        }
    }

    private fun prepareActiveItemContextLocked(itemId: String, preserveDraftInputs: Boolean) {
        if (activeItemId != itemId) {
            if (activeItemId != null) {
                itemEpoch += 1L
                loadGeneration += 1L
                submitGeneration += 1L
                revokeGenerationsBySlug.clear()
                val current = _state.value
                _state.value = if (preserveDraftInputs) {
                    current.copy(
                        activeItemId = itemId,
                        isVaultBlocked = false,
                        activeShares = emptyList(),
                        isLoading = false,
                        isSubmitting = false,
                        revokingSlugs = emptySet(),
                        statusMessage = null,
                        errorMessage = null,
                        lastCopiedShareUrl = null,
                    )
                } else {
                    PublicShareUiState(activeItemId = itemId)
                }
            } else {
                _state.value = _state.value.copy(activeItemId = itemId)
            }
            activeItemId = itemId
        }
    }

    private fun isCurrentLoadLocked(itemId: String, epoch: Long, generation: Long): Boolean {
        return activeItemId == itemId && itemEpoch == epoch && loadGeneration == generation
    }

    private fun isCurrentSubmitLocked(itemId: String, epoch: Long, generation: Long): Boolean {
        return activeItemId == itemId && itemEpoch == epoch && submitGeneration == generation
    }

    private fun resolveCredentials(authStore: TypicaAuthStore): Pair<URI, String> {
        return try {
            authStore.authenticatedEndpointAndToken()
        } catch (_: AuthFlowException.NotSignedIn) {
            throw ShareFlowException.NotSignedIn()
        } catch (_: AuthFlowException.InvalidEndpoint) {
            throw ShareFlowException.InvalidEndpoint()
        }
    }

    private fun resolveCredentials(endpointUrl: String?, bearerToken: String?): Pair<URI, String> {
        val rawEndpoint = endpointUrl?.trim()?.takeIf { it.isNotEmpty() }
            ?: throw ShareFlowException.NotSignedIn()
        val token = bearerToken?.trim()?.takeIf { it.isNotEmpty() }
            ?: throw ShareFlowException.NotSignedIn()
        val endpoint = TypicaShareApiClient.normalizeEndpoint(rawEndpoint)
        return endpoint to token
    }

    private data class LoadTicket(
        val itemId: String,
        val epoch: Long,
        val generation: Long,
        val endpoint: URI,
        val token: String,
    )

    private data class SubmitTicket(
        val itemId: String,
        val epoch: Long,
        val generation: Long,
        val endpoint: URI,
        val token: String,
        val request: CreatePublicShareRequest,
    )

    private data class RevokeTicket(
        val itemId: String?,
        val epoch: Long,
        val slug: String,
        val generation: Long,
        val endpoint: URI,
        val token: String,
    )
}
