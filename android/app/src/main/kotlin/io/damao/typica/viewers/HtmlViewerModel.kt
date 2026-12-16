package io.damao.typica.viewers

enum class HtmlViewerMode(val title: String) {
    PREVIEW("Preview"),
    SOURCE("Source"),
    SPLIT("Split"),
}

data class HtmlSandboxPolicy(
    val javaScriptEnabled: Boolean = false,
    val allowExternalNavigation: Boolean = false,
) {
    fun shouldAllowNavigation(url: String?, hasUserGesture: Boolean): Boolean {
        if (allowExternalNavigation) {
            return true
        }
        if (url.isNullOrBlank()) {
            return !hasUserGesture
        }
        val normalized = url.trim().lowercase()
        if (normalized == "about:blank" && !hasUserGesture) {
            return true
        }
        if ((normalized.startsWith("about:") || normalized.startsWith("data:text/html")) && !hasUserGesture) {
            return true
        }
        return false
    }

    fun wrapDocument(rawHtml: String): String {
        val trimmed = rawHtml.trim()
        val csp = if (javaScriptEnabled) {
            "<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; style-src 'unsafe-inline'; img-src data:; script-src 'unsafe-inline';\">"
        } else {
            "<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; style-src 'unsafe-inline'; img-src data:;\">"
        }
        if (trimmed.contains("<head", ignoreCase = true)) {
            return trimmed.replaceFirst(Regex("<head([^>]*)>", RegexOption.IGNORE_CASE), "<head$1>$csp")
        }
        return "<!DOCTYPE html><html><head>$csp</head><body>$rawHtml</body></html>"
    }
}

class HtmlViewerModel(
    var javaScriptEnabled: Boolean = false,
    var allowExternalNavigation: Boolean = false,
) {
    var mode: HtmlViewerMode = HtmlViewerMode.PREVIEW

    val sandboxPolicy: HtmlSandboxPolicy
        get() = HtmlSandboxPolicy(
            javaScriptEnabled = javaScriptEnabled,
            allowExternalNavigation = allowExternalNavigation,
        )
}
