package io.damao.typica

import android.content.Context
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.viewModels
import androidx.lifecycle.ViewModel
import androidx.lifecycle.ViewModelProvider
import io.damao.typica.data.TypicaRepository
import io.damao.typica.state.TypicaWorkspaceState
import io.damao.typica.ui.ObserveWindowPosture
import io.damao.typica.ui.TypicaWorkspaceScreen
import java.io.File

class TypicaWorkspaceViewModel(
    val workspaceState: TypicaWorkspaceState,
) : ViewModel() {
    override fun onCleared() {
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
        val repository = TypicaRepository.open(dbPath, blobsDir)
        val state = TypicaWorkspaceState(repository)
        state.bootstrapColdStart()
        @Suppress("UNCHECKED_CAST")
        return TypicaWorkspaceViewModel(state) as T
    }
}

class MainActivity : ComponentActivity() {
    private val viewModel: TypicaWorkspaceViewModel by viewModels {
        TypicaWorkspaceViewModelFactory(applicationContext)
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        setContent {
            ObserveWindowPosture(
                activity = this,
                workspaceState = viewModel.workspaceState,
            )
            TypicaWorkspaceScreen(
                workspaceState = viewModel.workspaceState,
            )
        }
    }
}
