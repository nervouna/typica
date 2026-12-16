package io.damao.typica

import android.content.Context
import android.os.Bundle
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.viewModels
import androidx.fragment.app.FragmentActivity
import androidx.lifecycle.ViewModel
import androidx.lifecycle.ViewModelProvider
import io.damao.typica.auth.AndroidBiometricAuthenticator
import io.damao.typica.auth.AndroidCredentialManagerPasskeyAuthorizer
import io.damao.typica.auth.AndroidKeystoreSecretStore
import io.damao.typica.auth.AndroidKeystoreVaultProtector
import io.damao.typica.auth.SharedPreferencesAuthMetadataStore
import io.damao.typica.auth.SharedPreferencesPinRateLimitStore
import io.damao.typica.auth.TypicaAuthStore
import io.damao.typica.auth.TypicaSecretAccounts
import io.damao.typica.data.TypicaRepository
import io.damao.typica.share.ShareUploadAuthRegistry
import io.damao.typica.state.TypicaWorkspaceState
import io.damao.typica.ui.ObserveWindowPosture
import io.damao.typica.ui.TypicaWorkspaceScreen
import java.io.File
import java.lang.ref.WeakReference
import java.util.concurrent.atomic.AtomicReference

class TypicaWorkspaceViewModel(
    val workspaceState: TypicaWorkspaceState,
    val authStore: TypicaAuthStore,
    private val activityHolder: AtomicReference<WeakReference<FragmentActivity>?>,
) : ViewModel() {
    fun attachActivity(activity: FragmentActivity?) {
        activityHolder.set(activity?.let { WeakReference(it) })
        authStore.refreshCapabilities()
    }

    override fun onCleared() {
        activityHolder.set(null)
        workspaceState.close()
        super.onCleared()
    }
}

class TypicaWorkspaceViewModelFactory(
    private val appContext: Context,
) : ViewModelProvider.Factory {
    override fun <T : ViewModel> create(modelClass: Class<T>): T {
        val dbPath = File(appContext.filesDir, "typica.db").absolutePath
        val blobsDir = File(appContext.filesDir, "blobs").absolutePath
        val repository = TypicaRepository.open(
            dbPath = dbPath,
            blobsDir = blobsDir,
            pinRateLimitStore = SharedPreferencesPinRateLimitStore(appContext),
        )
        val workspaceState = TypicaWorkspaceState(repository)
        workspaceState.bootstrapColdStart()

        val activityHolder = AtomicReference<WeakReference<FragmentActivity>?>(null)
        val secretStore = AndroidKeystoreSecretStore(appContext)
        val metadataStore = SharedPreferencesAuthMetadataStore(appContext)
        val biometricAuthenticator = AndroidBiometricAuthenticator(
            context = appContext,
            activityProvider = { activityHolder.get()?.get() },
        )
        val vaultProtector = AndroidKeystoreVaultProtector(
            context = appContext,
            authenticator = biometricAuthenticator,
        )
        val passkeyAuthorizer = AndroidCredentialManagerPasskeyAuthorizer(
            activityProvider = { activityHolder.get()?.get() },
        )

        val authStore = TypicaAuthStore(
            workspaceState = workspaceState,
            secretStore = secretStore,
            metadataStore = metadataStore,
            biometrics = biometricAuthenticator,
            vaultProtector = vaultProtector,
            passkeyAuthorizer = passkeyAuthorizer,
            onSessionChanged = { endpoint, token ->
                if (endpoint != null && token != null) {
                    ShareUploadAuthRegistry.persistCredentials(appContext, endpoint, token)
                } else {
                    ShareUploadAuthRegistry.clearPersistedCredentials(appContext)
                }
            },
        )
        ShareUploadAuthRegistry.syncEndpointProvider = {
            if (workspaceState.uiState.value.isAppLocked) null else authStore.normalizedEndpointUrl
        }
        ShareUploadAuthRegistry.bearerTokenProvider = {
            if (workspaceState.uiState.value.isAppLocked) null else secretStore.readSecret(TypicaSecretAccounts.BEARER_TOKEN)
        }
        authStore.loadPersistedSessionIfUnlocked()

        @Suppress("UNCHECKED_CAST")
        return TypicaWorkspaceViewModel(workspaceState, authStore, activityHolder) as T
    }
}

class MainActivity : FragmentActivity() {
    private val viewModel: TypicaWorkspaceViewModel by viewModels {
        TypicaWorkspaceViewModelFactory(applicationContext)
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        viewModel.attachActivity(this)
        enableEdgeToEdge()
        setContent {
            ObserveWindowPosture(
                activity = this,
                workspaceState = viewModel.workspaceState,
            )
            TypicaWorkspaceScreen(
                workspaceState = viewModel.workspaceState,
                authStore = viewModel.authStore,
            )
        }
    }

    override fun onResume() {
        super.onResume()
        viewModel.attachActivity(this)
        viewModel.authStore.loadPersistedSessionIfUnlocked()
    }

    override fun onDestroy() {
        if (isFinishing) {
            viewModel.attachActivity(null)
        }
        super.onDestroy()
    }
}
