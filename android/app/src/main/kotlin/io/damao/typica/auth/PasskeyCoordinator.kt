package io.damao.typica.auth

import android.app.Activity
import androidx.credentials.CreatePublicKeyCredentialRequest
import androidx.credentials.CreatePublicKeyCredentialResponse
import androidx.credentials.CredentialManager
import androidx.credentials.GetCredentialRequest
import androidx.credentials.GetPublicKeyCredentialOption
import androidx.credentials.PublicKeyCredential
import androidx.credentials.exceptions.CreateCredentialCancellationException
import androidx.credentials.exceptions.CreateCredentialException
import androidx.credentials.exceptions.GetCredentialCancellationException
import androidx.credentials.exceptions.GetCredentialException
import androidx.credentials.exceptions.NoCredentialException
import io.damao.typica.data.JsonValue
import io.damao.typica.data.TypicaJsonCodec
import java.net.URI

interface PasskeyAuthorizer {
    suspend fun createPasskey(requestJson: String): String
    suspend fun getPasskey(requestJson: String): String
}

class AndroidCredentialManagerPasskeyAuthorizer(
    private val activityProvider: () -> Activity?,
) : PasskeyAuthorizer {
    override suspend fun createPasskey(requestJson: String): String {
        val activity = activityProvider()
            ?: throw AuthFlowException.PasskeyFailed("Active Activity is required for Credential Manager.")
        val manager = CredentialManager.create(activity)
        val request = CreatePublicKeyCredentialRequest(requestJson = requestJson)
        return try {
            val result = manager.createCredential(activity, request)
            val pk = result as? CreatePublicKeyCredentialResponse
                ?: throw AuthFlowException.PasskeyFailed("Unexpected credential response type.")
            pk.registrationResponseJson
        } catch (_: CreateCredentialCancellationException) {
            throw AuthFlowException.PasskeyCancelled()
        } catch (err: CreateCredentialException) {
            throw AuthFlowException.PasskeyFailed(err.message ?: "Passkey creation failed.")
        }
    }

    override suspend fun getPasskey(requestJson: String): String {
        val activity = activityProvider()
            ?: throw AuthFlowException.PasskeyFailed("Active Activity is required for Credential Manager.")
        val manager = CredentialManager.create(activity)
        val option = GetPublicKeyCredentialOption(requestJson = requestJson)
        val request = GetCredentialRequest(listOf(option))
        return try {
            val result = manager.getCredential(activity, request)
            val pk = result.credential as? PublicKeyCredential
                ?: throw AuthFlowException.PasskeyFailed("Unexpected credential type returned.")
            pk.authenticationResponseJson
        } catch (_: GetCredentialCancellationException) {
            throw AuthFlowException.PasskeyCancelled()
        } catch (_: NoCredentialException) {
            throw AuthFlowException.PasskeyFailed("No matching passkey found for this relying party.")
        } catch (err: GetCredentialException) {
            throw AuthFlowException.PasskeyFailed(err.message ?: "Passkey authentication failed.")
        }
    }
}

class PasskeyCoordinator(
    private val apiClient: TypicaAuthApiClient,
    private val authorizer: PasskeyAuthorizer,
) {
    suspend fun registerPasskey(
        endpoint: URI,
        token: String,
        deviceName: String,
    ): PasskeyRegisterVerifyResponse {
        val challengeOptions = apiClient.fetchPasskeyRegistrationOptions(endpoint, token)
        val normalizedOptions = ensureRegistrationRpId(challengeOptions.options, endpoint.host)
        val requestJson = TypicaJsonCodec.encode(normalizedOptions, pretty = false)
        val responseJson = authorizer.createPasskey(requestJson)
        val parsedResponse = TypicaJsonCodec.parse(responseJson) as? JsonValue.Object
            ?: throw AuthFlowException.DecodingFailed()
        return apiClient.verifyPasskeyRegistration(
            endpoint = endpoint,
            token = token,
            challengeId = challengeOptions.challengeId,
            deviceName = deviceName,
            responseObject = parsedResponse,
        )
    }

    suspend fun signInWithPasskey(endpoint: URI): PasskeyLoginVerifyResponse {
        val challengeOptions = apiClient.fetchPasskeyLoginOptions(endpoint)
        val normalizedOptions = ensureLoginRpId(challengeOptions.options, endpoint.host)
        val requestJson = TypicaJsonCodec.encode(normalizedOptions, pretty = false)
        val responseJson = authorizer.getPasskey(requestJson)
        val parsedResponse = TypicaJsonCodec.parse(responseJson) as? JsonValue.Object
            ?: throw AuthFlowException.DecodingFailed()
        return apiClient.verifyPasskeyLogin(
            endpoint = endpoint,
            challengeId = challengeOptions.challengeId,
            responseObject = parsedResponse,
        )
    }

    private fun ensureRegistrationRpId(options: JsonValue.Object, host: String?): JsonValue.Object {
        val challenge = TypicaJsonCodec.asString(options.entries["challenge"])
        val userObj = options.entries["user"] as? JsonValue.Object
        val rpObj = options.entries["rp"] as? JsonValue.Object
        if (challenge.isNullOrBlank() || userObj == null || rpObj == null) {
            throw AuthFlowException.DecodingFailed()
        }
        val existingRpId = TypicaJsonCodec.asString(rpObj.entries["id"])
        if (!existingRpId.isNullOrBlank()) {
            return options
        }
        val fallbackHost = host?.takeIf { it.isNotBlank() } ?: throw AuthFlowException.DecodingFailed()
        val updatedRpEntries = LinkedHashMap(rpObj.entries)
        updatedRpEntries["id"] = JsonValue.Str(fallbackHost)
        val updatedTop = LinkedHashMap(options.entries)
        updatedTop["rp"] = JsonValue.Object(updatedRpEntries)
        return JsonValue.Object(updatedTop)
    }

    private fun ensureLoginRpId(options: JsonValue.Object, host: String?): JsonValue.Object {
        val challenge = TypicaJsonCodec.asString(options.entries["challenge"])
        if (challenge.isNullOrBlank()) {
            throw AuthFlowException.DecodingFailed()
        }
        val existingRpId = TypicaJsonCodec.asString(options.entries["rpId"])
        if (!existingRpId.isNullOrBlank()) {
            return options
        }
        val fallbackHost = host?.takeIf { it.isNotBlank() } ?: throw AuthFlowException.DecodingFailed()
        val updatedTop = LinkedHashMap(options.entries)
        updatedTop["rpId"] = JsonValue.Str(fallbackHost)
        return JsonValue.Object(updatedTop)
    }
}
