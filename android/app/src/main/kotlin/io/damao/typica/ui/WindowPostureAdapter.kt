package io.damao.typica.ui

import android.app.Activity
import androidx.compose.material3.windowsizeclass.ExperimentalMaterial3WindowSizeClassApi
import androidx.compose.material3.windowsizeclass.WindowWidthSizeClass
import androidx.compose.material3.windowsizeclass.calculateWindowSizeClass
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalDensity
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.window.layout.FoldingFeature
import androidx.window.layout.WindowInfoTracker
import androidx.window.layout.WindowLayoutInfo
import androidx.window.layout.WindowMetricsCalculator
import io.damao.typica.state.FoldOrientation
import io.damao.typica.state.FoldState
import io.damao.typica.state.FoldingPosture
import io.damao.typica.state.TypicaWorkspaceState
import io.damao.typica.state.WidthSizeBucket
import io.damao.typica.state.WindowGeometry
import kotlinx.coroutines.flow.map

@OptIn(ExperimentalMaterial3WindowSizeClassApi::class)
@Composable
fun ObserveWindowPosture(
    activity: Activity,
    workspaceState: TypicaWorkspaceState,
) {
    val configuration = LocalConfiguration.current
    val density = LocalDensity.current.density.coerceAtLeast(1f)
    val sizeClass = calculateWindowSizeClass(activity)
    val widthBucket = when (sizeClass.widthSizeClass) {
        WindowWidthSizeClass.Compact -> WidthSizeBucket.COMPACT
        WindowWidthSizeClass.Medium -> WidthSizeBucket.MEDIUM
        WindowWidthSizeClass.Expanded -> WidthSizeBucket.EXPANDED
        else -> WidthSizeBucket.COMPACT
    }

    val metricsBounds = WindowMetricsCalculator.getOrCreate()
        .computeCurrentWindowMetrics(activity)
        .bounds
    val windowWidthPx = metricsBounds.width()
    val windowHeightPx = metricsBounds.height()
    val widthDp = if (windowWidthPx > 0) {
        (windowWidthPx / density).toInt()
    } else {
        configuration.screenWidthDp
    }
    val heightDp = if (windowHeightPx > 0) {
        (windowHeightPx / density).toInt()
    } else {
        configuration.screenHeightDp
    }

    val layoutInfo by WindowInfoTracker.getOrCreate(activity)
        .windowLayoutInfo(activity)
        .map { info ->
            extractWindowGeometry(
                layoutInfo = info,
                widthDp = widthDp,
                heightDp = heightDp,
                windowWidthPx = windowWidthPx.coerceAtLeast(1),
                windowHeightPx = windowHeightPx.coerceAtLeast(1),
                density = density,
                widthBucket = widthBucket,
            )
        }
        .collectAsStateWithLifecycle(
            initialValue = WindowGeometry(
                widthDp = widthDp,
                heightDp = heightDp,
                widthSizeBucket = widthBucket,
            )
        )

    LaunchedEffect(layoutInfo) {
        workspaceState.updateWindowGeometry(layoutInfo)
    }
}

private fun extractWindowGeometry(
    layoutInfo: WindowLayoutInfo,
    widthDp: Int,
    heightDp: Int,
    windowWidthPx: Int,
    windowHeightPx: Int,
    density: Float,
    widthBucket: WidthSizeBucket,
): WindowGeometry {
    val folding = layoutInfo.displayFeatures.filterIsInstance<FoldingFeature>().firstOrNull()
    val posture = if (folding == null) {
        FoldingPosture()
    } else {
        val orientation = if (folding.orientation == FoldingFeature.Orientation.VERTICAL) {
            FoldOrientation.VERTICAL_HINGE
        } else {
            FoldOrientation.HORIZONTAL_HINGE
        }
        val state = if (folding.state == FoldingFeature.State.HALF_OPENED) {
            FoldState.HALF_OPENED
        } else {
            FoldState.FLAT
        }
        val rawRatio = if (orientation == FoldOrientation.VERTICAL_HINGE) {
            folding.bounds.left.toFloat() / windowWidthPx.toFloat()
        } else {
            folding.bounds.top.toFloat() / windowHeightPx.toFloat()
        }
        val hingeDp = if (orientation == FoldOrientation.VERTICAL_HINGE) {
            folding.bounds.width() / density
        } else {
            folding.bounds.height() / density
        }
        FoldingPosture(
            hasFold = true,
            isSeparating = folding.isSeparating,
            orientation = orientation,
            state = state,
            hingeBoundsDp = hingeDp.coerceAtLeast(0f),
            paneSplitRatio = if (rawRatio in 0.25f..0.75f) rawRatio else 0.5f,
        )
    }
    return WindowGeometry(
        widthDp = widthDp,
        heightDp = heightDp,
        widthSizeBucket = widthBucket,
        posture = posture,
    )
}
