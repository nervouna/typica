package io.damao.typica.state

enum class AdaptiveLayoutMode {
    COMPACT,
    MEDIUM,
    EXPANDED,
}

enum class FoldOrientation {
    NONE,
    VERTICAL_HINGE,
    HORIZONTAL_HINGE,
}

enum class FoldState {
    FLAT,
    HALF_OPENED,
}

enum class CompactRoute {
    FOLDERS,
    ITEM_LIST,
    EDITOR,
    GRAPH,
}

enum class WorkspacePaneFocus {
    SIDEBAR,
    LIST,
    EDITOR,
    INSPECTOR,
}

enum class WidthSizeBucket {
    COMPACT,
    MEDIUM,
    EXPANDED,
}

data class FoldingPosture(
    val hasFold: Boolean = false,
    val isSeparating: Boolean = false,
    val orientation: FoldOrientation = FoldOrientation.NONE,
    val state: FoldState = FoldState.FLAT,
    val hingeBoundsDp: Float = 0f,
    val paneSplitRatio: Float = 0.5f,
)

data class WindowGeometry(
    val widthDp: Int = 412,
    val heightDp: Int = 915,
    val widthSizeBucket: WidthSizeBucket? = null,
    val posture: FoldingPosture = FoldingPosture(),
)

object AdaptiveLayoutResolver {
    const val COMPACT_BREAKPOINT_DP = 600
    const val EXPANDED_BREAKPOINT_DP = 960

    fun resolve(geometry: WindowGeometry): AdaptiveLayoutMode {
        val verticalFoldSplit = geometry.posture.hasFold &&
            geometry.posture.orientation == FoldOrientation.VERTICAL_HINGE &&
            (geometry.posture.isSeparating || geometry.posture.state == FoldState.HALF_OPENED)

        if (geometry.widthDp >= EXPANDED_BREAKPOINT_DP) {
            return AdaptiveLayoutMode.EXPANDED
        }

        if (verticalFoldSplit) {
            return AdaptiveLayoutMode.MEDIUM
        }

        if (geometry.widthDp > 0) {
            return when {
                geometry.widthDp < COMPACT_BREAKPOINT_DP -> AdaptiveLayoutMode.COMPACT
                else -> AdaptiveLayoutMode.MEDIUM
            }
        }

        return when (geometry.widthSizeBucket) {
            WidthSizeBucket.EXPANDED -> AdaptiveLayoutMode.EXPANDED
            WidthSizeBucket.MEDIUM -> AdaptiveLayoutMode.MEDIUM
            WidthSizeBucket.COMPACT, null -> AdaptiveLayoutMode.COMPACT
        }
    }

    fun resolveCompactRoute(
        previousMode: AdaptiveLayoutMode,
        nextMode: AdaptiveLayoutMode,
        currentRoute: CompactRoute,
        selectedItemId: String?,
        selectedFolderId: String?,
    ): CompactRoute {
        if (nextMode != AdaptiveLayoutMode.COMPACT) {
            return currentRoute
        }
        if (previousMode != AdaptiveLayoutMode.COMPACT) {
            return when {
                selectedItemId != null -> CompactRoute.EDITOR
                selectedFolderId != null -> CompactRoute.ITEM_LIST
                else -> CompactRoute.ITEM_LIST
            }
        }
        return currentRoute
    }
}
