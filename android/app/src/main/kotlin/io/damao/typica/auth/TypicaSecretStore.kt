package io.damao.typica.auth

import android.content.Context
import android.os.Build
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyPermanentlyInvalidatedException
import android.security.keystore.KeyProperties
import android.util.Base64
import androidx.biometric.BiometricManager
import androidx.biometric.BiometricPrompt
import androidx.core.content.ContextCompat
import androidx.fragment.app.FragmentActivity
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.suspendCancellableCoroutine
import kotlinx.coroutines.withContext
import java.security.KeyStore
import java.util.concurrent.ConcurrentHashMap
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec
import kotlin.coroutines.resume
import kotlin.coroutines.resumeWithException

object TypicaSecretAccounts {
    const val BEARER_TOKEN = "auth.bearer_token"
    const val VAULT_PASSPHRASE = "vault.passphrase"
}

interface TypicaSecretStore {
    fun saveSecret(account: String, value: String)
    fun readSecret(account: String): String?
    fun deleteSecret(account: String)
}

class InMemorySecretStore : TypicaSecretStore {
    private val map = ConcurrentHashMap<String, String>()

    override fun saveSecret(account: String, value: String) {
        map[account] = value
    }

    override fun readSecret(account: String): String? {
        return map[account]
    }

    override fun deleteSecret(account: String) {
        map.remove(account)
    }
}

class AndroidKeystoreSecretStore(
    context: Context,
) : TypicaSecretStore {
    private val prefs = context.applicationContext.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)

    override fun saveSecret(account: String, value: String) {
        val key = getOrCreateSecretKey()
        val cipher = Cipher.getInstance(TRANSFORMATION)
        cipher.init(Cipher.ENCRYPT_MODE, key)
        val iv = cipher.iv
        val plainBytes = value.toByteArray(Charsets.UTF_8)
        val ciphertext = cipher.doFinal(plainBytes)
        plainBytes.fill(0)
        val packed = ByteArray(1 + iv.size + ciphertext.size)
        packed[0] = iv.size.toByte()
        System.arraycopy(iv, 0, packed, 1, iv.size)
        System.arraycopy(ciphertext, 0, packed, 1 + iv.size, ciphertext.size)
        val encoded = Base64.encodeToString(packed, Base64.NO_WRAP)
        prefs.edit().putString(account, encoded).apply()
    }

    override fun readSecret(account: String): String? {
        val encoded = prefs.getString(account, null)?.takeIf { it.isNotBlank() } ?: return null
        return runCatching {
            val packed = Base64.decode(encoded, Base64.NO_WRAP)
            if (packed.size < 2) {
                return null
            }
            val ivLen = packed[0].toInt() and 0xFF
            if (ivLen == 0 || packed.size <= 1 + ivLen) {
                return null
            }
            val iv = packed.copyOfRange(1, 1 + ivLen)
            val ciphertext = packed.copyOfRange(1 + ivLen, packed.size)
            val key = getExistingSecretKey() ?: return null
            val cipher = Cipher.getInstance(TRANSFORMATION)
            cipher.init(Cipher.DECRYPT_MODE, key, GCMParameterSpec(GCM_TAG_BITS, iv))
            val plain = cipher.doFinal(ciphertext)
            val text = String(plain, Charsets.UTF_8)
            plain.fill(0)
            text
        }.getOrNull()
    }

    override fun deleteSecret(account: String) {
        prefs.edit().remove(account).apply()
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
        private const val PREFS_NAME = "typica_auth_secrets"
        private const val ANDROID_KEYSTORE = "AndroidKeyStore"
        private const val KEYSTORE_ALIAS = "typica_auth_session_key"
        private const val TRANSFORMATION = "AES/GCM/NoPadding"
        private const val GCM_TAG_BITS = 128
    }
}

interface AuthMetadataStore {
    fun getString(key: String): String?
    fun putString(key: String, value: String?)
    fun getBoolean(key: String, defaultValue: Boolean): Boolean
    fun putBoolean(key: String, value: Boolean)
}

class InMemoryAuthMetadataStore : AuthMetadataStore {
    private val strings = ConcurrentHashMap<String, String>()
    private val booleans = ConcurrentHashMap<String, Boolean>()

    override fun getString(key: String): String? = strings[key]

    override fun putString(key: String, value: String?) {
        if (value == null) {
            strings.remove(key)
        } else {
            strings[key] = value
        }
    }

    override fun getBoolean(key: String, defaultValue: Boolean): Boolean {
        return booleans[key] ?: defaultValue
    }

    override fun putBoolean(key: String, value: Boolean) {
        booleans[key] = value
    }
}

class SharedPreferencesAuthMetadataStore(
    context: Context,
) : AuthMetadataStore {
    private val prefs = context.applicationContext.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)

    override fun getString(key: String): String? = prefs.getString(key, null)

    override fun putString(key: String, value: String?) {
        prefs.edit().apply {
            if (value == null) remove(key) else putString(key, value)
        }.apply()
    }

    override fun getBoolean(key: String, defaultValue: Boolean): Boolean {
        return prefs.getBoolean(key, defaultValue)
    }

    override fun putBoolean(key: String, value: Boolean) {
        prefs.edit().putBoolean(key, value).apply()
    }

    companion object {
        private const val PREFS_NAME = "typica_auth_metadata"
    }
}

interface TypicaBiometricEvaluating {
    fun canEvaluateBiometrics(): Boolean
    suspend fun evaluateBiometrics(title: String, subtitle: String): Boolean
}

interface VaultBiometricSecretProtector {
    fun isSupported(): Boolean
    fun hasProtectedPassphrase(): Boolean
    suspend fun protectPassphrase(passphrase: String)
    suspend fun unprotectPassphrase(): String?
    fun clearProtectedPassphrase()
}

class InMemoryVaultBiometricProtector(
    private val biometrics: TypicaBiometricEvaluating,
    private val secretStore: TypicaSecretStore,
) : VaultBiometricSecretProtector {
    override fun isSupported(): Boolean = biometrics.canEvaluateBiometrics()

    override fun hasProtectedPassphrase(): Boolean {
        return !secretStore.readSecret(TypicaSecretAccounts.VAULT_PASSPHRASE).isNullOrEmpty()
    }

    override suspend fun protectPassphrase(passphrase: String) {
        if (!isSupported()) {
            throw AuthFlowException.BiometricsUnavailable()
        }
        secretStore.saveSecret(TypicaSecretAccounts.VAULT_PASSPHRASE, passphrase)
    }

    override suspend fun unprotectPassphrase(): String? {
        if (!isSupported()) {
            throw AuthFlowException.BiometricsUnavailable()
        }
        val ok = biometrics.evaluateBiometrics(
            title = "Unlock Privacy Vault",
            subtitle = "Authenticate to decrypt your Privacy Vault key",
        )
        if (!ok) {
            return null
        }
        return secretStore.readSecret(TypicaSecretAccounts.VAULT_PASSPHRASE)
    }

    override fun clearProtectedPassphrase() {
        secretStore.deleteSecret(TypicaSecretAccounts.VAULT_PASSPHRASE)
    }
}

class AndroidBiometricAuthenticator(
    private val context: Context,
    private val activityProvider: () -> FragmentActivity?,
) : TypicaBiometricEvaluating {
    private val appContext = context.applicationContext

    override fun canEvaluateBiometrics(): Boolean {
        val manager = BiometricManager.from(appContext)
        return manager.canAuthenticate(BiometricManager.Authenticators.BIOMETRIC_STRONG) ==
            BiometricManager.BIOMETRIC_SUCCESS
    }

    override suspend fun evaluateBiometrics(title: String, subtitle: String): Boolean {
        if (!canEvaluateBiometrics()) {
            throw AuthFlowException.BiometricsUnavailable()
        }
        val activity = activityProvider() ?: throw AuthFlowException.BiometricsUnavailable()
        return withContext(Dispatchers.Main) {
            suspendCancellableCoroutine { continuation ->
                val executor = ContextCompat.getMainExecutor(activity)
                val prompt = BiometricPrompt(
                    activity,
                    executor,
                    object : BiometricPrompt.AuthenticationCallback() {
                        override fun onAuthenticationSucceeded(result: BiometricPrompt.AuthenticationResult) {
                            if (continuation.isActive) {
                                continuation.resume(true)
                            }
                        }

                        override fun onAuthenticationError(errorCode: Int, errString: CharSequence) {
                            if (!continuation.isActive) {
                                return
                            }
                            if (errorCode == BiometricPrompt.ERROR_USER_CANCELED ||
                                errorCode == BiometricPrompt.ERROR_NEGATIVE_BUTTON ||
                                errorCode == BiometricPrompt.ERROR_CANCELED
                            ) {
                                continuation.resume(false)
                            } else {
                                continuation.resumeWithException(
                                    AuthFlowException.BiometricsFailed(errString.toString())
                                )
                            }
                        }
                    },
                )
                val promptInfo = BiometricPrompt.PromptInfo.Builder()
                    .setTitle(title)
                    .setSubtitle(subtitle)
                    .setAllowedAuthenticators(BiometricManager.Authenticators.BIOMETRIC_STRONG)
                    .setNegativeButtonText("Cancel")
                    .build()
                continuation.invokeOnCancellation { prompt.cancelAuthentication() }
                prompt.authenticate(promptInfo)
            }
        }
    }

    suspend fun authenticateCryptoObject(
        title: String,
        subtitle: String,
        cryptoObject: BiometricPrompt.CryptoObject,
    ): BiometricPrompt.CryptoObject? {
        if (!canEvaluateBiometrics()) {
            throw AuthFlowException.BiometricsUnavailable()
        }
        val activity = activityProvider() ?: throw AuthFlowException.BiometricsUnavailable()
        return withContext(Dispatchers.Main) {
            suspendCancellableCoroutine { continuation ->
                val executor = ContextCompat.getMainExecutor(activity)
                val prompt = BiometricPrompt(
                    activity,
                    executor,
                    object : BiometricPrompt.AuthenticationCallback() {
                        override fun onAuthenticationSucceeded(result: BiometricPrompt.AuthenticationResult) {
                            if (continuation.isActive) {
                                continuation.resume(result.cryptoObject)
                            }
                        }

                        override fun onAuthenticationError(errorCode: Int, errString: CharSequence) {
                            if (!continuation.isActive) {
                                return
                            }
                            if (errorCode == BiometricPrompt.ERROR_USER_CANCELED ||
                                errorCode == BiometricPrompt.ERROR_NEGATIVE_BUTTON ||
                                errorCode == BiometricPrompt.ERROR_CANCELED
                            ) {
                                continuation.resume(null)
                            } else {
                                continuation.resumeWithException(
                                    AuthFlowException.BiometricsFailed(errString.toString())
                                )
                            }
                        }
                    },
                )
                val promptInfo = BiometricPrompt.PromptInfo.Builder()
                    .setTitle(title)
                    .setSubtitle(subtitle)
                    .setAllowedAuthenticators(BiometricManager.Authenticators.BIOMETRIC_STRONG)
                    .setNegativeButtonText("Cancel")
                    .build()
                continuation.invokeOnCancellation { prompt.cancelAuthentication() }
                prompt.authenticate(promptInfo, cryptoObject)
            }
        }
    }
}

class AndroidKeystoreVaultProtector(
    context: Context,
    private val authenticator: AndroidBiometricAuthenticator,
) : VaultBiometricSecretProtector {
    private val prefs = context.applicationContext.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)

    override fun isSupported(): Boolean = authenticator.canEvaluateBiometrics()

    override fun hasProtectedPassphrase(): Boolean {
        return !prefs.getString(KEY_VAULT_PASSPHRASE_ENC, null).isNullOrBlank()
    }

    override suspend fun protectPassphrase(passphrase: String) {
        if (!isSupported()) {
            throw AuthFlowException.BiometricsUnavailable()
        }
        val cipher = prepareEncryptCipher()
        val authedCrypto = authenticator.authenticateCryptoObject(
            title = "Protect Privacy Vault Key",
            subtitle = "Confirm biometrics to protect your vault passphrase in Android Keystore",
            cryptoObject = BiometricPrompt.CryptoObject(cipher),
        ) ?: throw AuthFlowException.BiometricsFailed("Biometric verification cancelled.")
        val authedCipher = authedCrypto.cipher
            ?: throw AuthFlowException.BiometricsFailed("Missing Keystore cipher after authentication.")
        val plainBytes = passphrase.toByteArray(Charsets.UTF_8)
        try {
            val iv = authedCipher.iv
            val ciphertext = authedCipher.doFinal(plainBytes)
            val packed = ByteArray(1 + iv.size + ciphertext.size)
            packed[0] = iv.size.toByte()
            System.arraycopy(iv, 0, packed, 1, iv.size)
            System.arraycopy(ciphertext, 0, packed, 1 + iv.size, ciphertext.size)
            prefs.edit().putString(KEY_VAULT_PASSPHRASE_ENC, Base64.encodeToString(packed, Base64.NO_WRAP)).apply()
        } finally {
            plainBytes.fill(0)
        }
    }

    override suspend fun unprotectPassphrase(): String? {
        if (!isSupported()) {
            throw AuthFlowException.BiometricsUnavailable()
        }
        val encoded = prefs.getString(KEY_VAULT_PASSPHRASE_ENC, null)?.takeIf { it.isNotBlank() } ?: return null
        val packed = Base64.decode(encoded, Base64.NO_WRAP)
        if (packed.size < 2) {
            clearProtectedPassphrase()
            return null
        }
        val ivLen = packed[0].toInt() and 0xFF
        if (ivLen == 0 || packed.size <= 1 + ivLen) {
            clearProtectedPassphrase()
            return null
        }
        val iv = packed.copyOfRange(1, 1 + ivLen)
        val ciphertext = packed.copyOfRange(1 + ivLen, packed.size)
        val cipher = prepareDecryptCipher(iv)
        val authedCrypto = authenticator.authenticateCryptoObject(
            title = "Unlock Privacy Vault",
            subtitle = "Authenticate to unlock your E2EE Privacy Vault",
            cryptoObject = BiometricPrompt.CryptoObject(cipher),
        ) ?: return null
        val authedCipher = authedCrypto.cipher
            ?: throw AuthFlowException.BiometricsFailed("Missing Keystore cipher after authentication.")
        val plainBytes = authedCipher.doFinal(ciphertext)
        return try {
            String(plainBytes, Charsets.UTF_8)
        } finally {
            plainBytes.fill(0)
        }
    }

    override fun clearProtectedPassphrase() {
        prefs.edit().remove(KEY_VAULT_PASSPHRASE_ENC).apply()
        runCatching {
            val ks = KeyStore.getInstance(ANDROID_KEYSTORE).apply { load(null) }
            if (ks.containsAlias(VAULT_KEYSTORE_ALIAS)) {
                ks.deleteEntry(VAULT_KEYSTORE_ALIAS)
            }
        }
    }

    private fun prepareEncryptCipher(): Cipher {
        val key = getOrCreateBiometricKey()
        return try {
            Cipher.getInstance(TRANSFORMATION).apply {
                init(Cipher.ENCRYPT_MODE, key)
            }
        } catch (_: KeyPermanentlyInvalidatedException) {
            clearProtectedPassphrase()
            val freshKey = getOrCreateBiometricKey()
            Cipher.getInstance(TRANSFORMATION).apply {
                init(Cipher.ENCRYPT_MODE, freshKey)
            }
        }
    }

    private fun prepareDecryptCipher(iv: ByteArray): Cipher {
        val key = getExistingBiometricKey() ?: throw AuthFlowException.BiometricKeyInvalidated()
        return try {
            Cipher.getInstance(TRANSFORMATION).apply {
                init(Cipher.DECRYPT_MODE, key, GCMParameterSpec(GCM_TAG_BITS, iv))
            }
        } catch (_: KeyPermanentlyInvalidatedException) {
            clearProtectedPassphrase()
            throw AuthFlowException.BiometricKeyInvalidated()
        }
    }

    private fun getExistingBiometricKey(): SecretKey? {
        val ks = KeyStore.getInstance(ANDROID_KEYSTORE).apply { load(null) }
        return ks.getKey(VAULT_KEYSTORE_ALIAS, null) as? SecretKey
    }

    private fun getOrCreateBiometricKey(): SecretKey {
        getExistingBiometricKey()?.let { return it }
        val generator = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, ANDROID_KEYSTORE)
        val builder = KeyGenParameterSpec.Builder(
            VAULT_KEYSTORE_ALIAS,
            KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT,
        )
            .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
            .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
            .setKeySize(256)
            .setUserAuthenticationRequired(true)
            .setInvalidatedByBiometricEnrollment(true)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            builder.setUserAuthenticationParameters(0, KeyProperties.AUTH_BIOMETRIC_STRONG)
        } else {
            @Suppress("DEPRECATION")
            builder.setUserAuthenticationValidityDurationSeconds(-1)
        }
        generator.init(builder.build())
        return generator.generateKey()
    }

    companion object {
        private const val PREFS_NAME = "typica_vault_biometric_secrets"
        private const val KEY_VAULT_PASSPHRASE_ENC = "vault_passphrase_enc"
        private const val ANDROID_KEYSTORE = "AndroidKeyStore"
        private const val VAULT_KEYSTORE_ALIAS = "typica_vault_biometric_key"
        private const val TRANSFORMATION = "AES/GCM/NoPadding"
        private const val GCM_TAG_BITS = 128
    }
}
