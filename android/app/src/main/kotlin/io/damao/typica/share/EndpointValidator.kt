package io.damao.typica.share

import java.net.URI

object EndpointValidator {
    private val loopbackHosts = setOf("localhost", "127.0.0.1", "::1", "[::1]")

    fun isAllowed(uri: URI): Boolean {
        val scheme = uri.scheme?.lowercase() ?: return false
        val host = uri.host?.lowercase()?.takeIf { it.isNotBlank() } ?: return false
        return when (scheme) {
            "https" -> true
            "http" -> host in loopbackHosts
            else -> false
        }
    }

    fun isAllowed(rawUrl: String): Boolean {
        return normalizedEndpointUrl(rawUrl) != null
    }

    fun normalizedEndpointUrl(raw: String): URI? {
        var trimmed = raw.trim()
        while (trimmed.endsWith("/")) {
            trimmed = trimmed.dropLast(1)
        }
        if (trimmed.isEmpty()) {
            return null
        }
        val uri = runCatching { URI(trimmed) }.getOrNull() ?: return null
        if (!isAllowed(uri)) {
            return null
        }
        return uri
    }

    fun resolveUploadUrl(rawUploadUrl: String?, baseUri: URI, sha256: String): URI {
        val trimmed = rawUploadUrl?.trim().orEmpty()
        if (trimmed.isNotEmpty()) {
            val resolved = runCatching { baseUri.resolve(trimmed) }.getOrNull()
                ?: throw IllegalArgumentException("Invalid blob upload endpoint URL")
            if (!isAllowed(resolved)) {
                throw IllegalArgumentException("Rejected remote cleartext http:// blob upload URL")
            }
            return resolved
        }
        return URI("${baseUri.toString().trimEnd('/')}/v1/blobs/upload/$sha256")
    }
}
