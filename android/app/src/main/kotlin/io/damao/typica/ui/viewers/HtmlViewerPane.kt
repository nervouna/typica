package io.damao.typica.ui.viewers

import android.annotation.SuppressLint
import android.webkit.WebResourceRequest
import android.webkit.WebView
import android.webkit.WebViewClient
import androidx.compose.foundation.background
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.FilterChip
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import io.damao.typica.state.EditorFindMatch
import io.damao.typica.state.EditorPresentationMode
import io.damao.typica.ui.theme.LocalTypicaColors
import io.damao.typica.viewers.HtmlSandboxPolicy
import io.damao.typica.viewers.HtmlViewerMode
import io.damao.typica.viewers.HtmlViewerModel
import io.damao.typica.viewers.StructuredViewerFindSupport

@SuppressLint("SetJavaScriptEnabled")
@Composable
fun SandboxedHtmlWebView(
    htmlDocument: String,
    policy: HtmlSandboxPolicy,
    modifier: Modifier = Modifier,
) {
    val colors = LocalTypicaColors.current
    var blockedNotice by remember { mutableStateOf<String?>(null) }

    Column(modifier = modifier, verticalArrangement = Arrangement.spacedBy(4.dp)) {
        blockedNotice?.let { notice ->
            Text(
                text = notice,
                style = MaterialTheme.typography.labelSmall,
                color = colors.error,
            )
        }
        AndroidView(
            modifier = Modifier
                .fillMaxSize()
                .clip(RoundedCornerShape(10.dp))
                .background(colors.bgSecondary),
            factory = { ctx ->
                WebView(ctx).apply {
                    settings.javaScriptEnabled = policy.javaScriptEnabled
                    settings.allowFileAccess = false
                    settings.allowContentAccess = false
                    settings.domStorageEnabled = false
                    settings.setSupportMultipleWindows(false)
                    webViewClient = object : WebViewClient() {
                        override fun shouldOverrideUrlLoading(
                            view: WebView?,
                            request: WebResourceRequest?,
                        ): Boolean {
                            val target = request?.url?.toString()
                            val hasGesture = request?.hasGesture() == true
                            val allow = policy.shouldAllowNavigation(target, hasGesture)
                            if (!allow) {
                                blockedNotice = "Blocked sandboxed navigation: ${target ?: "unknown"}"
                            }
                            return !allow
                        }
                    }
                }
            },
            update = { webView ->
                webView.settings.javaScriptEnabled = policy.javaScriptEnabled
                webView.settings.allowFileAccess = false
                webView.settings.allowContentAccess = false
                webView.settings.domStorageEnabled = false
                webView.webViewClient = object : WebViewClient() {
                    override fun shouldOverrideUrlLoading(
                        view: WebView?,
                        request: WebResourceRequest?,
                    ): Boolean {
                        val target = request?.url?.toString()
                        val hasGesture = request?.hasGesture() == true
                        val allow = policy.shouldAllowNavigation(target, hasGesture)
                        if (!allow) {
                            blockedNotice = "Blocked sandboxed navigation: ${target ?: "unknown"}"
                        }
                        return !allow
                    }
                }
                val wrapped = policy.wrapDocument(htmlDocument)
                webView.loadDataWithBaseURL(null, wrapped, "text/html", "UTF-8", null)
            },
        )
    }
}

@Composable
fun HtmlViewerPane(
    itemId: String,
    sourceText: String,
    onSourceChange: (String) -> Unit,
    readOnly: Boolean = false,
    modifier: Modifier = Modifier,
    presentationMode: EditorPresentationMode = EditorPresentationMode.LIVE_PREVIEW,
    presentationSyncToken: Long = 0L,
    findMatches: List<EditorFindMatch> = emptyList(),
    activeFindMatchIndex: Int? = null,
    findRevealToken: Long = 0L,
    draftSelectionStart: Int = 0,
    draftSelectionEnd: Int = 0,
    onSelectionChange: (Int, Int) -> Unit = { _, _ -> },
    onSourceChangeWithSelection: ((String, Int, Int) -> Unit)? = null,
) {
    val colors = LocalTypicaColors.current
    val model = remember(itemId) { HtmlViewerModel() }
    var mode by remember(itemId) { mutableStateOf(model.mode) }
    var lastAppliedPresentationToken by remember(itemId) { mutableStateOf(presentationSyncToken) }
    var lastAppliedFindRevealToken by remember(itemId) { mutableLongStateOf(0L) }
    var jsEnabled by remember(itemId) { mutableStateOf(false) }

    LaunchedEffect(itemId, presentationSyncToken) {
        if (presentationSyncToken != lastAppliedPresentationToken) {
            lastAppliedPresentationToken = presentationSyncToken
            val next = when (presentationMode) {
                EditorPresentationMode.LIVE_PREVIEW -> HtmlViewerMode.PREVIEW
                EditorPresentationMode.SOURCE -> HtmlViewerMode.SOURCE
                EditorPresentationMode.SPLIT -> HtmlViewerMode.SPLIT
            }
            mode = next
            model.mode = next
        }
    }

    LaunchedEffect(itemId, findRevealToken) {
        if (findRevealToken != lastAppliedFindRevealToken) {
            lastAppliedFindRevealToken = findRevealToken
            val hasActiveMatch = StructuredViewerFindSupport.shouldAutoSwitchToSource(
                matches = findMatches,
                activeMatchIndex = activeFindMatchIndex,
            )
            val next = StructuredViewerFindSupport.resolveHtmlModeForFind(mode, hasActiveMatch)
            if (next != mode) {
                mode = next
                model.mode = next
            }
        }
    }
    var allowExternalNav by remember(itemId) { mutableStateOf(false) }

    val policy = HtmlSandboxPolicy(
        javaScriptEnabled = jsEnabled,
        allowExternalNavigation = allowExternalNav,
    )

    Column(
        modifier = modifier.fillMaxSize(),
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .horizontalScroll(rememberScrollState()),
            horizontalArrangement = Arrangement.spacedBy(6.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            HtmlViewerMode.entries.forEach { m ->
                FilterChip(
                    selected = mode == m,
                    onClick = {
                        mode = m
                        model.mode = m
                    },
                    label = { Text(m.title) },
                )
            }
            FilterChip(
                selected = jsEnabled,
                onClick = {
                    jsEnabled = !jsEnabled
                    model.javaScriptEnabled = jsEnabled
                },
                label = { Text(if (jsEnabled) "JS On" else "JS Off") },
            )
            FilterChip(
                selected = allowExternalNav,
                onClick = {
                    allowExternalNav = !allowExternalNav
                    model.allowExternalNavigation = allowExternalNav
                },
                label = { Text(if (allowExternalNav) "Nav Open" else "Nav Blocked") },
            )
        }

        Text(
            text = "Sandboxed Preview · JS=${if (jsEnabled) "enabled" else "disabled"} · Navigation=${if (allowExternalNav) "open" else "blocked"}",
            style = MaterialTheme.typography.labelSmall,
            color = colors.fgMuted,
        )

        when (mode) {
            HtmlViewerMode.PREVIEW -> {
                SandboxedHtmlWebView(
                    htmlDocument = sourceText,
                    policy = policy,
                    modifier = Modifier
                        .fillMaxWidth()
                        .weight(1f),
                )
            }
            HtmlViewerMode.SOURCE -> {
                StructuredSourceFindEditor(
                    itemId = itemId,
                    sourceText = sourceText,
                    onSourceChange = onSourceChange,
                    readOnly = readOnly,
                    modifier = Modifier
                        .fillMaxWidth()
                        .weight(1f),
                    findMatches = findMatches,
                    activeFindMatchIndex = activeFindMatchIndex,
                    findRevealToken = findRevealToken,
                    draftSelectionStart = draftSelectionStart,
                    draftSelectionEnd = draftSelectionEnd,
                    onSelectionChange = onSelectionChange,
                    onSourceChangeWithSelection = onSourceChangeWithSelection,
                )
            }
            HtmlViewerMode.SPLIT -> {
                SandboxedHtmlWebView(
                    htmlDocument = sourceText,
                    policy = policy,
                    modifier = Modifier
                        .fillMaxWidth()
                        .weight(1f),
                )
                StructuredSourceFindEditor(
                    itemId = itemId,
                    sourceText = sourceText,
                    onSourceChange = onSourceChange,
                    readOnly = readOnly,
                    modifier = Modifier
                        .fillMaxWidth()
                        .weight(1f),
                    findMatches = findMatches,
                    activeFindMatchIndex = activeFindMatchIndex,
                    findRevealToken = findRevealToken,
                    draftSelectionStart = draftSelectionStart,
                    draftSelectionEnd = draftSelectionEnd,
                    onSelectionChange = onSelectionChange,
                    onSourceChangeWithSelection = onSourceChangeWithSelection,
                )
            }
        }
    }
}
