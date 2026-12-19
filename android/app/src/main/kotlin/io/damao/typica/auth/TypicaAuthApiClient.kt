package io.damao.typica.auth

import io.damao.typica.data.JsonValue
import io.damao.typica.data.TypicaJsonCodec
import io.damao.typica.share.EndpointValidator
import io.damao.typica.share.HttpTransportResponse
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import java.io.ByteArrayOutputStream
import java.net.HttpURLConnection
import java.net.URI
import java.net.URL
import java.util.Locale

sealed class AuthFlowException(message: String) : Exception(message) {
    class InvalidEndpoint :
        AuthFlowException("Enter a valid HTTPS server endpoint URL (or HTTP for localhost).")

    class InvalidInput(message: String) : AuthFlowException(message)

    class HttpError(
        val status: Int,
        message: String,
        val retryAfterSeconds: Int? = null,
    ) : AuthFlowException("Server returned HTTP $status: $message") {
        val detailMessage: String = message
    }

    class DecodingFailed : AuthFlowException("Unable to decode server response.")

    class BiometricsUnavailable :
        AuthFlowException("Strong biometric authentication is unavailable on this device.")

    class BiometricsFailed(message: String) : AuthFlowException(message)

    class BiometricKeyInvalidated :
        AuthFlowException("Biometric enrollment changed; re-enter your vault passphrase to re-enable biometric unlock.")

    class PasskeyCancelled : AuthFlowException("Passkey authentication was cancelled.")

    class PasskeyFailed(message: String) : AuthFlowException(message)

    class NotSignedIn : AuthFlowException("Sign in or configure a bearer token first.")

    class VaultNotConfigured : AuthFlowException("Privacy Vault is not configured on the server yet.")

    class VaultAlreadyConfiguredOnServer :
        AuthFlowException("Privacy Vault is already configured on the server. Import the existing server vault parameters instead.")
}

interface AuthHTTPTransport {
    suspend fun send(
        method: String,
        url: String,
        headers: Map<String, String>,
        body: ByteArray?,
    ): HttpTransportResponse
}

typealias AuthHttpTransport = AuthHTTPTransport

class HttpUrlConnectionAuthTransport : AuthHttpTransport {
    override suspend fun send(
        method: String,
        url: String,
        headers: Map<String, String>,
        body: ByteArray?,
    ): HttpTransportResponse = withContext(Dispatchers.IO) {
        val uri = URI(url)
        if (!EndpointValidator.isAllowed(uri)) {
            throw AuthFlowException.InvalidEndpoint()
        }
        val conn = (URL(url).openConnection() as HttpURLConnection).apply {
            requestMethod = method
            connectTimeout = 15_000
            readTimeout = 30_000
            instanceFollowRedirects = false
            for ((k, v) in headers) {
                setRequestProperty(k, v)
            }
            if (body != null) {
                doOutput = true
                setFixedLengthStreamingMode(body.size)
            }
        }
        try {
            if (body != null) {
                conn.outputStream.use { it.write(body) }
            }
            val code = conn.responseCode
            val stream = if (code in 200..299) conn.inputStream else conn.errorStream
            val bytes = stream?.use { input ->
                val out = ByteArrayOutputStream()
                input.copyTo(out)
                out.toByteArray()
            } ?: ByteArray(0)
            val responseHeaders = linkedMapOf<String, String>()
            conn.headerFields?.forEach { (key, values) ->
                if (key != null && !values.isNullOrEmpty()) {
                    responseHeaders[key.lowercase(Locale.US)] = values.last()
                }
            }
            HttpTransportResponse(statusCode = code, body = bytes, headers = responseHeaders)
        } finally {
            conn.disconnect()
        }
    }
}

data class AuthOwnerInfo(
    val username: String,
)

data class AuthSessionResponse(
    val owner: AuthOwnerInfo,
    val token: String,
    val tokenId: String,
    val tokenType: String,
    val scopes: List<String>,
    val expiresAt: Long?,
)

enum class AuthTokenType(val wireValue: String, val displayTitle: String) {
    PAT("pat", "PAT"),
    MCP("mcp", "MCP"),
    SESSION("session", "Session"),
}

enum class AuthTokenScope(val wireValue: String) {
    ITEMS_READ("items:read"),
    ITEMS_WRITE("items:write"),
    SEARCH("search"),
    AI_READ("ai:read"),
    OWNER("owner"),
}

data class AuthTokenRecord(
    val id: String,
    val name: String,
    val tokenType: String,
    val scopes: List<String>,
    val folderScope: List<String>?,
    val expiresAt: Long?,
    val lastUsedAt: Long?,
    val revokedAt: Long?,
    val createdAt: Long,
)

data class CreatedTokenResponse(
    val id: String,
    val name: String,
    val token: String,
    val tokenType: String,
    val scopes: List<String>,
    val folderScope: List<String>?,
    val expiresAt: Long?,
    val createdAt: Long,
)

data class VaultParamsResponse(
    val configured: Boolean,
    val vaultKdfSalt: String?,
    val vaultKeyCheck: String?,
    val updatedAt: Long?,
)

data class PasskeyChallengeOptions(
    val challengeId: String,
    val expiresAt: Long?,
    val options: JsonValue.Object,
)

data class PasskeyRegisterVerifyResponse(
    val verified: Boolean,
    val credentialId: String,
    val deviceName: String,
    val credentialDeviceType: String?,
    val credentialBackedUp: Boolean?,
    val createdAt: Long?,
)

data class PasskeyLoginVerifyResponse(
    val verified: Boolean,
    val owner: AuthOwnerInfo,
    val credentialId: String,
    val token: String,
    val tokenId: String,
    val tokenType: String,
    val scopes: List<String>,
    val expiresAt: Long?,
)

data class PasskeyRecord(
    val credentialId: String,
    val deviceName: String,
    val transports: List<String>,
    val createdAt: Long,
    val lastUsedAt: Long?,
)

data class RevokePasskeyResponse(
    val ok: Boolean,
    val credentialId: String,
    val deleted: Boolean,
)

data class ChangePasswordResponse(
    val ok: Boolean,
    val updatedAt: Long,
    val revokedSessions: Int,
)

class TypicaAuthApiClient(
    private val transport: AuthHttpTransport = HttpUrlConnectionAuthTransport(),
) {
    companion object {
        fun normalizeEndpoint(raw: String): URI {
            return EndpointValidator.normalizedEndpointUrl(raw)
                ?: throw AuthFlowException.InvalidEndpoint()
        }
    }

    suspend fun loginWithPassword(
        endpoint: URI,
        username: String,
        password: String,
        deviceName: String? = "Typica Android",
    ): AuthSessionResponse {
        val body = linkedMapOf<String, Any?>(
            "username" to username,
            "password" to password,
        )
        if (!deviceName.isNullOrBlank()) {
            body["device_name"] = deviceName
        }
        val obj = sendJsonObject(endpoint, "/v1/auth/login/password", "POST", null, body)
        return decodeSessionResponse(obj)
    }

    suspend fun setupOwner(
        endpoint: URI,
        username: String,
        password: String,
        bootstrapSecret: String?,
        deviceName: String? = "Typica Android",
    ): AuthSessionResponse {
        val body = linkedMapOf<String, Any?>(
            "username" to username,
            "password" to password,
        )
        if (!deviceName.isNullOrBlank()) {
            body["device_name"] = deviceName
        }
        if (!bootstrapSecret.isNullOrBlank()) {
            body["bootstrap_secret"] = bootstrapSecret
        }
        val obj = sendJsonObject(endpoint, "/v1/auth/setup", "POST", null, body)
        return decodeSessionResponse(obj)
    }

    suspend fun logout(endpoint: URI, token: String) {
        sendJsonObject(endpoint, "/v1/auth/logout", "POST", token, emptyMap())
    }

    suspend fun fetchPasskeyRegistrationOptions(
        endpoint: URI,
        token: String,
    ): PasskeyChallengeOptions {
        val obj = sendJsonObject(endpoint, "/v1/auth/passkey/register/options", "POST", token, emptyMap())
        val challengeId = TypicaJsonCodec.asString(obj["challenge_id"]) ?: throw AuthFlowException.DecodingFailed()
        val expiresAt = TypicaJsonCodec.asLong(obj["expires_at"])
        val options = obj["options"] as? JsonValue.Object ?: throw AuthFlowException.DecodingFailed()
        return PasskeyChallengeOptions(
            challengeId = challengeId,
            expiresAt = expiresAt,
            options = options,
        )
    }

    suspend fun verifyPasskeyRegistration(
        endpoint: URI,
        token: String,
        challengeId: String,
        deviceName: String,
        responseObject: JsonValue.Object,
    ): PasskeyRegisterVerifyResponse {
        val bodyJson = TypicaJsonCodec.encode(
            JsonValue.Object(
                linkedMapOf(
                    "challenge_id" to JsonValue.Str(challengeId),
                    "device_name" to JsonValue.Str(deviceName),
                    "response" to responseObject,
                )
            ),
            pretty = false,
        )
        val obj = sendRawJsonObject(endpoint, "/v1/auth/passkey/register/verify", "POST", token, bodyJson)
        val verified = TypicaJsonCodec.asBoolean(obj["verified"]) ?: throw AuthFlowException.DecodingFailed()
        val credentialId = TypicaJsonCodec.asString(obj["credential_id"]) ?: throw AuthFlowException.DecodingFailed()
        val returnedDevice = TypicaJsonCodec.asString(obj["device_name"]) ?: deviceName
        return PasskeyRegisterVerifyResponse(
            verified = verified,
            credentialId = credentialId,
            deviceName = returnedDevice,
            credentialDeviceType = TypicaJsonCodec.asString(obj["credential_device_type"]),
            credentialBackedUp = TypicaJsonCodec.asBoolean(obj["credential_backed_up"]),
            createdAt = TypicaJsonCodec.asLong(obj["created_at"]),
        )
    }

    suspend fun fetchPasskeyLoginOptions(endpoint: URI): PasskeyChallengeOptions {
        val obj = sendJsonObject(endpoint, "/v1/auth/passkey/login/options", "POST", null, emptyMap())
        val challengeId = TypicaJsonCodec.asString(obj["challenge_id"]) ?: throw AuthFlowException.DecodingFailed()
        val expiresAt = TypicaJsonCodec.asLong(obj["expires_at"])
        val options = obj["options"] as? JsonValue.Object ?: throw AuthFlowException.DecodingFailed()
        return PasskeyChallengeOptions(
            challengeId = challengeId,
            expiresAt = expiresAt,
            options = options,
        )
    }

    suspend fun verifyPasskeyLogin(
        endpoint: URI,
        challengeId: String,
        responseObject: JsonValue.Object,
    ): PasskeyLoginVerifyResponse {
        val bodyJson = TypicaJsonCodec.encode(
            JsonValue.Object(
                linkedMapOf(
                    "challenge_id" to JsonValue.Str(challengeId),
                    "response" to responseObject,
                )
            ),
            pretty = false,
        )
        val obj = sendRawJsonObject(endpoint, "/v1/auth/passkey/login/verify", "POST", null, bodyJson)
        val verified = TypicaJsonCodec.asBoolean(obj["verified"]) ?: throw AuthFlowException.DecodingFailed()
        val ownerObj = (obj["owner"] as? JsonValue.Object)?.entries ?: throw AuthFlowException.DecodingFailed()
        val username = TypicaJsonCodec.asString(ownerObj["username"]) ?: throw AuthFlowException.DecodingFailed()
        val credentialId = TypicaJsonCodec.asString(obj["credential_id"]) ?: throw AuthFlowException.DecodingFailed()
        val token = TypicaJsonCodec.asString(obj["token"]) ?: throw AuthFlowException.DecodingFailed()
        val tokenId = TypicaJsonCodec.asString(obj["token_id"]) ?: ""
        val tokenType = TypicaJsonCodec.asString(obj["token_type"]) ?: "session"
        val scopes = (obj["scopes"] as? JsonValue.Array)?.elements?.mapNotNull {
            TypicaJsonCodec.asString(it)
        } ?: emptyList()
        return PasskeyLoginVerifyResponse(
            verified = verified,
            owner = AuthOwnerInfo(username = username),
            credentialId = credentialId,
            token = token,
            tokenId = tokenId,
            tokenType = tokenType,
            scopes = scopes,
            expiresAt = TypicaJsonCodec.asLong(obj["expires_at"]),
        )
    }

    suspend fun listPasskeys(endpoint: URI, token: String): List<PasskeyRecord> {
        val obj = sendJsonObject(endpoint, "/v1/auth/passkeys", "GET", token, null)
        val list = (obj["passkeys"] as? JsonValue.Array)?.elements ?: throw AuthFlowException.DecodingFailed()
        return list.map { elem ->
            val map = (elem as? JsonValue.Object)?.entries ?: throw AuthFlowException.DecodingFailed()
            PasskeyRecord(
                credentialId = TypicaJsonCodec.asString(map["credential_id"]) ?: throw AuthFlowException.DecodingFailed(),
                deviceName = TypicaJsonCodec.asString(map["device_name"]) ?: "",
                transports = (map["transports"] as? JsonValue.Array)?.elements?.mapNotNull {
                    TypicaJsonCodec.asString(it)
                } ?: emptyList(),
                createdAt = TypicaJsonCodec.asLong(map["created_at"]) ?: 0L,
                lastUsedAt = TypicaJsonCodec.asLong(map["last_used_at"]),
            )
        }
    }

    suspend fun revokePasskey(endpoint: URI, token: String, id: String): RevokePasskeyResponse {
        val encodedId = java.net.URLEncoder.encode(id, Charsets.UTF_8.name()).replace("+", "%20")
        val obj = sendJsonObject(endpoint, "/v1/auth/passkeys/$encodedId", "DELETE", token, null)
        return RevokePasskeyResponse(
            ok = TypicaJsonCodec.asBoolean(obj["ok"]) ?: true,
            credentialId = TypicaJsonCodec.asString(obj["credential_id"]) ?: id,
            deleted = TypicaJsonCodec.asBoolean(obj["deleted"]) ?: true,
        )
    }

    suspend fun changePassword(
        endpoint: URI,
        token: String,
        currentPassword: String,
        newPassword: String,
        revokeOtherSessions: Boolean = true,
    ): ChangePasswordResponse {
        val body = linkedMapOf<String, Any?>(
            "current_password" to currentPassword,
            "new_password" to newPassword,
            "revoke_other_sessions" to revokeOtherSessions,
        )
        val obj = sendJsonObject(endpoint, "/v1/auth/password", "PUT", token, body)
        return ChangePasswordResponse(
            ok = TypicaJsonCodec.asBoolean(obj["ok"]) ?: true,
            updatedAt = TypicaJsonCodec.asLong(obj["updated_at"]) ?: 0L,
            revokedSessions = TypicaJsonCodec.asLong(obj["revoked_sessions"])?.toInt() ?: 0,
        )
    }

    suspend fun listTokens(endpoint: URI, token: String): List<AuthTokenRecord> {
        val obj = sendJsonObject(endpoint, "/v1/auth/tokens", "GET", token, null)
        val list = (obj["tokens"] as? JsonValue.Array)?.elements ?: throw AuthFlowException.DecodingFailed()
        return list.map { elem ->
            val map = (elem as? JsonValue.Object)?.entries ?: throw AuthFlowException.DecodingFailed()
            AuthTokenRecord(
                id = TypicaJsonCodec.asString(map["id"]) ?: throw AuthFlowException.DecodingFailed(),
                name = TypicaJsonCodec.asString(map["name"]) ?: "",
                tokenType = TypicaJsonCodec.asString(map["token_type"]) ?: "pat",
                scopes = (map["scopes"] as? JsonValue.Array)?.elements?.mapNotNull {
                    TypicaJsonCodec.asString(it)
                } ?: emptyList(),
                folderScope = (map["folder_scope"] as? JsonValue.Array)?.elements?.mapNotNull {
                    TypicaJsonCodec.asString(it)
                },
                expiresAt = TypicaJsonCodec.asLong(map["expires_at"]),
                lastUsedAt = TypicaJsonCodec.asLong(map["last_used_at"]),
                revokedAt = TypicaJsonCodec.asLong(map["revoked_at"]),
                createdAt = TypicaJsonCodec.asLong(map["created_at"]) ?: 0L,
            )
        }
    }

    suspend fun createToken(
        endpoint: URI,
        token: String,
        name: String,
        tokenType: AuthTokenType,
        scopes: List<AuthTokenScope>,
        folderScope: List<String>? = null,
        expiresInSeconds: Int? = null,
    ): CreatedTokenResponse {
        val body = linkedMapOf<String, Any?>(
            "name" to name,
            "token_type" to tokenType.wireValue,
            "scopes" to scopes.map { it.wireValue },
        )
        if (!folderScope.isNullOrEmpty()) {
            body["folder_scope"] = folderScope
        }
        if (expiresInSeconds != null) {
            body["expires_in_seconds"] = expiresInSeconds
        }
        val obj = sendJsonObject(endpoint, "/v1/auth/tokens", "POST", token, body)
        return CreatedTokenResponse(
            id = TypicaJsonCodec.asString(obj["id"]) ?: throw AuthFlowException.DecodingFailed(),
            name = TypicaJsonCodec.asString(obj["name"]) ?: name,
            token = TypicaJsonCodec.asString(obj["token"]) ?: throw AuthFlowException.DecodingFailed(),
            tokenType = TypicaJsonCodec.asString(obj["token_type"]) ?: tokenType.wireValue,
            scopes = (obj["scopes"] as? JsonValue.Array)?.elements?.mapNotNull {
                TypicaJsonCodec.asString(it)
            } ?: emptyList(),
            folderScope = (obj["folder_scope"] as? JsonValue.Array)?.elements?.mapNotNull {
                TypicaJsonCodec.asString(it)
            },
            expiresAt = TypicaJsonCodec.asLong(obj["expires_at"]),
            createdAt = TypicaJsonCodec.asLong(obj["created_at"]) ?: 0L,
        )
    }

    suspend fun revokeToken(endpoint: URI, token: String, id: String) {
        val encodedId = java.net.URLEncoder.encode(id, Charsets.UTF_8.name()).replace("+", "%20")
        sendJsonObject(endpoint, "/v1/auth/tokens/$encodedId", "DELETE", token, null)
    }

    suspend fun fetchVaultParams(endpoint: URI, token: String): VaultParamsResponse {
        val obj = sendJsonObject(endpoint, "/v1/auth/vault/params", "GET", token, null)
        val configured = TypicaJsonCodec.asBoolean(obj["configured"]) ?: throw AuthFlowException.DecodingFailed()
        return VaultParamsResponse(
            configured = configured,
            vaultKdfSalt = TypicaJsonCodec.asString(obj["vault_kdf_salt"]),
            vaultKeyCheck = TypicaJsonCodec.asString(obj["vault_key_check"]),
            updatedAt = TypicaJsonCodec.asLong(obj["updated_at"]),
        )
    }

    suspend fun setupVaultParams(
        endpoint: URI,
        token: String,
        vaultKdfSalt: String,
        vaultKeyCheck: String,
        overwrite: Boolean = false,
    ): VaultParamsResponse {
        val body = linkedMapOf<String, Any?>(
            "vault_kdf_salt" to vaultKdfSalt,
            "vault_key_check" to vaultKeyCheck,
            "overwrite" to overwrite,
        )
        val obj = sendJsonObject(endpoint, "/v1/auth/vault/setup", "PUT", token, body)
        val configured = TypicaJsonCodec.asBoolean(obj["configured"]) ?: true
        return VaultParamsResponse(
            configured = configured,
            vaultKdfSalt = TypicaJsonCodec.asString(obj["vault_kdf_salt"]),
            vaultKeyCheck = TypicaJsonCodec.asString(obj["vault_key_check"]),
            updatedAt = TypicaJsonCodec.asLong(obj["updated_at"]),
        )
    }

    private fun decodeSessionResponse(obj: Map<String, JsonValue>): AuthSessionResponse {
        val ownerObj = (obj["owner"] as? JsonValue.Object)?.entries ?: throw AuthFlowException.DecodingFailed()
        val username = TypicaJsonCodec.asString(ownerObj["username"]) ?: throw AuthFlowException.DecodingFailed()
        val token = TypicaJsonCodec.asString(obj["token"]) ?: throw AuthFlowException.DecodingFailed()
        val tokenId = TypicaJsonCodec.asString(obj["token_id"]) ?: ""
        val tokenType = TypicaJsonCodec.asString(obj["token_type"]) ?: "session"
        val scopes = (obj["scopes"] as? JsonValue.Array)?.elements?.mapNotNull {
            TypicaJsonCodec.asString(it)
        } ?: emptyList()
        return AuthSessionResponse(
            owner = AuthOwnerInfo(username = username),
            token = token,
            tokenId = tokenId,
            tokenType = tokenType,
            scopes = scopes,
            expiresAt = TypicaJsonCodec.asLong(obj["expires_at"]),
        )
    }

    private suspend fun sendJsonObject(
        endpoint: URI,
        path: String,
        method: String,
        token: String?,
        bodyObject: Map<String, Any?>?,
    ): Map<String, JsonValue> {
        val rawBody = bodyObject?.let { TypicaJsonCodec.encodeObject(it, pretty = false) }
        return sendRawJsonObject(endpoint, path, method, token, rawBody)
    }

    private suspend fun sendRawJsonObject(
        endpoint: URI,
        path: String,
        method: String,
        token: String?,
        rawBodyJson: String?,
    ): Map<String, JsonValue> {
        if (!EndpointValidator.isAllowed(endpoint)) {
            throw AuthFlowException.InvalidEndpoint()
        }
        val targetUrl = "${endpoint.toString().trimEnd('/')}$path"
        val headers = linkedMapOf("Accept" to "application/json")
        if (!token.isNullOrBlank()) {
            headers["Authorization"] = "Bearer $token"
        }
        val bodyBytes = if (rawBodyJson != null) {
            headers["Content-Type"] = "application/json"
            rawBodyJson.toByteArray(Charsets.UTF_8)
        } else {
            null
        }
        val response = transport.send(
            method = method,
            url = targetUrl,
            headers = headers,
            body = bodyBytes,
        )
        if (response.statusCode !in 200..299) {
            throw decodeHttpError(response.statusCode, response.body, response.headers)
        }
        val text = response.body.toString(Charsets.UTF_8)
        return TypicaJsonCodec.parseObjectOrNull(text) ?: throw AuthFlowException.DecodingFailed()
    }

    private fun decodeHttpError(
        status: Int,
        body: ByteArray,
        headers: Map<String, String> = emptyMap(),
    ): AuthFlowException.HttpError {
        val text = body.toString(Charsets.UTF_8).trim()
        val obj = TypicaJsonCodec.parseObjectOrNull(text)
        val baseMessage = obj?.let {
            TypicaJsonCodec.asString(it["message"])?.takeIf { s -> s.isNotBlank() }
                ?: TypicaJsonCodec.asString(it["error"])?.takeIf { s -> s.isNotBlank() }
        } ?: text.ifBlank { "Request failed" }
        val retryAfterSeconds = if (status == 429) {
            val bodyRetry = obj?.let { TypicaJsonCodec.asLong(it["retry_after_seconds"])?.toInt() }
            val headerRetry = headers.entries.firstOrNull {
                it.key.equals("Retry-After", ignoreCase = true)
            }?.value?.trim()?.toIntOrNull()
            (bodyRetry ?: headerRetry)?.takeIf { it > 0 }
        } else {
            null
        }
        val finalMessage = if (status == 429 && retryAfterSeconds != null && !baseMessage.contains(retryAfterSeconds.toString())) {
            "$baseMessage (retry after ${retryAfterSeconds}s)"
        } else {
            baseMessage
        }
        return AuthFlowException.HttpError(
            status = status,
            message = finalMessage,
            retryAfterSeconds = retryAfterSeconds,
        )
    }
}
