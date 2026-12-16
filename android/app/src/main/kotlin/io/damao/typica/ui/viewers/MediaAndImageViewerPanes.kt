package io.damao.typica.ui.viewers

import android.graphics.BitmapFactory
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.gestures.detectTransformGestures
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Button
import androidx.compose.material3.FilterChip
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Slider
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.media3.common.MediaItem
import androidx.media3.common.PlaybackException
import androidx.media3.common.Player
import androidx.media3.exoplayer.ExoPlayer
import androidx.media3.ui.PlayerView
import io.damao.typica.ui.theme.LocalTypicaColors
import io.damao.typica.viewers.FilePreviewKind
import io.damao.typica.viewers.FileViewerModel
import io.damao.typica.viewers.ImageViewerModel
import io.damao.typica.viewers.MediaViewerModel
import kotlinx.coroutines.delay
import uniffi.typica_ffi.FfiItem
import uniffi.typica_ffi.FfiItemKind

@Composable
fun ImageViewerPane(
    item: FfiItem,
    sourceText: String,
    cachedBlobBytes: ByteArray?,
    onSourceChange: (String) -> Unit,
    modifier: Modifier = Modifier,
) {
    val colors = LocalTypicaColors.current
    val model = remember(item.id) { ImageViewerModel() }
    var zoomScale by remember(item.id) { mutableFloatStateOf(1.0f) }
    var panOffset by remember(item.id) { mutableStateOf(Offset.Zero) }
    var caption by remember(item.id) { mutableStateOf("") }
    var altText by remember(item.id) { mutableStateOf("") }
    var ocrText by remember(item.id) { mutableStateOf("") }
    var sourceUrl by remember(item.id) { mutableStateOf<String?>(null) }

    LaunchedEffect(item.id, sourceText, cachedBlobBytes) {
        model.load(item, cachedBlobBytes, contentOverride = sourceText)
        caption = model.caption
        altText = model.altText
        ocrText = model.ocrText
        sourceUrl = model.sourceUrl
    }

    val bitmap = remember(item.id, cachedBlobBytes) {
        cachedBlobBytes?.let { bytes ->
            runCatching { BitmapFactory.decodeByteArray(bytes, 0, bytes.size)?.asImageBitmap() }.getOrNull()
        }
    }

    fun syncSidecar() {
        model.caption = caption
        model.altText = altText
        model.ocrText = ocrText
        onSourceChange(model.serializedContentInline())
    }

    Column(
        modifier = modifier
            .fillMaxSize()
            .verticalScroll(rememberScrollState()),
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            OutlinedButton(onClick = {
                model.zoomScale = zoomScale
                model.zoomOut()
                zoomScale = model.zoomScale
            }) {
                Text("-")
            }
            Text(
                text = "${(zoomScale * 100).toInt()}%",
                style = MaterialTheme.typography.labelMedium,
                color = colors.fgSecondary,
            )
            OutlinedButton(onClick = {
                model.zoomScale = zoomScale
                model.zoomIn()
                zoomScale = model.zoomScale
            }) {
                Text("+")
            }
            OutlinedButton(onClick = {
                model.resetZoom()
                zoomScale = model.zoomScale
                panOffset = Offset.Zero
            }) {
                Text("Reset")
            }
        }

        Box(
            modifier = Modifier
                .fillMaxWidth()
                .height(280.dp)
                .clip(RoundedCornerShape(10.dp))
                .background(colors.bgSecondary)
                .pointerInput(item.id) {
                    detectTransformGestures { _, pan, zoom, _ ->
                        val nextScale = (zoomScale * zoom).coerceIn(0.25f, 8.0f)
                        zoomScale = nextScale
                        panOffset = if (nextScale <= 1.0f) Offset.Zero else panOffset + pan
                    }
                }
                .pointerInput(item.id) {
                    detectTapGestures(
                        onDoubleTap = {
                            if (zoomScale > 1.05f) {
                                zoomScale = 1.0f
                                panOffset = Offset.Zero
                            } else {
                                zoomScale = 2.0f
                            }
                        }
                    )
                },
            contentAlignment = Alignment.Center,
        ) {
            if (bitmap != null) {
                Image(
                    bitmap = bitmap,
                    contentDescription = altText.ifBlank { item.title },
                    contentScale = ContentScale.Fit,
                    modifier = Modifier
                        .fillMaxSize()
                        .graphicsLayer(
                            scaleX = zoomScale,
                            scaleY = zoomScale,
                            translationX = panOffset.x,
                            translationY = panOffset.y,
                        ),
                )
            } else {
                Text(
                    text = sourceUrl ?: "Image blob not cached locally (${item.mimeType})",
                    style = MaterialTheme.typography.bodySmall,
                    color = colors.fgMuted,
                    modifier = Modifier.padding(16.dp),
                )
            }
        }

        OutlinedTextField(
            value = caption,
            onValueChange = {
                caption = it
                syncSidecar()
            },
            label = { Text("Caption") },
            modifier = Modifier.fillMaxWidth(),
        )
        OutlinedTextField(
            value = altText,
            onValueChange = {
                altText = it
                syncSidecar()
            },
            label = { Text("Alt Text") },
            modifier = Modifier.fillMaxWidth(),
        )
        OutlinedTextField(
            value = ocrText,
            onValueChange = {
                ocrText = it
                syncSidecar()
            },
            label = { Text("Extracted OCR Text") },
            modifier = Modifier.fillMaxWidth(),
        )
    }
}

@Composable
fun MediaViewerPane(
    item: FfiItem,
    sourceText: String,
    cachedBlobBytes: ByteArray?,
    onSourceChange: (String) -> Unit,
    modifier: Modifier = Modifier,
) {
    val colors = LocalTypicaColors.current
    val context = LocalContext.current
    val model = remember(item.id) { MediaViewerModel(item.kind) }
    val loadState by model.loadState.collectAsStateWithLifecycle()
    var transcript by remember(item.id) { mutableStateOf("") }
    var notes by remember(item.id) { mutableStateOf("") }
    var currentSeconds by remember(item.id) { mutableStateOf(0.0) }
    var durationSeconds by remember(item.id) { mutableStateOf(0.0) }
    var isPlaying by remember(item.id) { mutableStateOf(false) }
    var playbackRate by remember(item.id) { mutableFloatStateOf(1.0f) }
    var runtimeError by remember(item.id) { mutableStateOf<String?>(null) }

    LaunchedEffect(item.id, sourceText, cachedBlobBytes) {
        model.load(
            item = item,
            cachedBlobBytes = cachedBlobBytes,
            cacheDir = context.cacheDir,
            contentOverride = sourceText,
        )
        transcript = model.transcriptText
        notes = model.notesText
        durationSeconds = model.durationSeconds
        runtimeError = model.playbackError
    }

    val playbackUri = loadState.playbackUriString
    val exoPlayer = remember(item.id, loadState.isLoaded, playbackUri) {
        if (!loadState.isLoaded || playbackUri == null) {
            null
        } else {
            ExoPlayer.Builder(context).build().apply {
                setMediaItem(MediaItem.fromUri(playbackUri))
                prepare()
            }
        }
    }

    DisposableEffect(exoPlayer) {
        if (exoPlayer == null) {
            onDispose {}
        } else {
            val listener = object : Player.Listener {
                override fun onIsPlayingChanged(playing: Boolean) {
                    isPlaying = playing
                }

                override fun onPlayerError(error: PlaybackException) {
                    runtimeError = error.message ?: "Media playback failed"
                }
            }
            exoPlayer.addListener(listener)
            onDispose {
                exoPlayer.removeListener(listener)
                exoPlayer.release()
            }
        }
    }

    LaunchedEffect(exoPlayer, isPlaying) {
        while (exoPlayer != null) {
            currentSeconds = exoPlayer.currentPosition / 1000.0
            val durMs = exoPlayer.duration
            if (durMs > 0) {
                durationSeconds = durMs / 1000.0
            }
            delay(250)
        }
    }

    fun syncSidecar() {
        model.transcriptText = transcript
        model.notesText = notes
        onSourceChange(model.serializedContentInline())
    }

    Column(
        modifier = modifier
            .fillMaxSize()
            .verticalScroll(rememberScrollState()),
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        if (item.kind == FfiItemKind.VIDEO && exoPlayer != null) {
            AndroidView(
                modifier = Modifier
                    .fillMaxWidth()
                    .height(220.dp)
                    .clip(RoundedCornerShape(10.dp)),
                factory = { ctx ->
                    PlayerView(ctx).apply {
                        useController = true
                        player = exoPlayer
                    }
                },
                update = { pv ->
                    if (pv.player !== exoPlayer) {
                        pv.player = exoPlayer
                    }
                },
            )
        }

        Row(
            modifier = Modifier
                .fillMaxWidth()
                .horizontalScroll(rememberScrollState()),
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Button(
                enabled = loadState.isLoaded && exoPlayer != null,
                onClick = {
                    val p = exoPlayer ?: return@Button
                    if (p.isPlaying) p.pause() else p.play()
                },
            ) {
                Text(if (isPlaying) "Pause" else "Play")
            }
            Text(
                text = "${MediaViewerModel.formatTimestamp(currentSeconds)} / ${MediaViewerModel.formatTimestamp(durationSeconds)}",
                fontFamily = FontFamily.Monospace,
                style = MaterialTheme.typography.bodySmall,
                color = colors.fgSecondary,
            )
            listOf(0.75f, 1.0f, 1.25f, 1.5f, 2.0f).forEach { rate ->
                FilterChip(
                    selected = playbackRate == rate,
                    onClick = {
                        playbackRate = rate
                        exoPlayer?.setPlaybackSpeed(rate)
                    },
                    label = { Text("${rate}x") },
                )
            }
        }

        if (durationSeconds > 0.0) {
            Slider(
                value = currentSeconds.toFloat().coerceIn(0f, durationSeconds.toFloat()),
                onValueChange = { targetSec ->
                    currentSeconds = targetSec.toDouble()
                    exoPlayer?.seekTo((targetSec * 1000f).toLong())
                },
                valueRange = 0f..durationSeconds.toFloat(),
                modifier = Modifier.fillMaxWidth(),
            )
        }

        runtimeError?.let { err ->
            Text(text = err, color = colors.error, style = MaterialTheme.typography.bodySmall)
        }

        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(
                text = if (loadState.isUsingLocalCache) "Source: Local R2 Cache" else "Source: ${playbackUri ?: "Unavailable"}",
                style = MaterialTheme.typography.labelSmall,
                color = colors.fgMuted,
            )
            OutlinedButton(onClick = {
                model.currentTimeSeconds = currentSeconds
                model.transcriptText = transcript
                model.insertTimestampAtCurrentTime()
                transcript = model.transcriptText
                syncSidecar()
            }) {
                Text("Insert Timestamp")
            }
        }

        if (loadState.segments.isNotEmpty()) {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .background(colors.bgSecondary, RoundedCornerShape(8.dp))
                    .padding(8.dp),
                verticalArrangement = Arrangement.spacedBy(4.dp),
            ) {
                loadState.segments.forEach { seg ->
                    Row(
                        modifier = Modifier
                            .fillMaxWidth()
                            .clickable {
                                exoPlayer?.seekTo((seg.timestampSeconds * 1000.0).toLong())
                                currentSeconds = seg.timestampSeconds
                            }
                            .padding(vertical = 2.dp),
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        Text(
                            text = "[${seg.formattedTimestamp}]",
                            fontFamily = FontFamily.Monospace,
                            style = MaterialTheme.typography.bodySmall,
                            color = colors.accent,
                        )
                        Text(
                            text = seg.text,
                            style = MaterialTheme.typography.bodySmall,
                            color = colors.fgPrimary,
                        )
                    }
                }
            }
        }

        OutlinedTextField(
            value = transcript,
            onValueChange = {
                transcript = it
                syncSidecar()
            },
            label = { Text("Timestamped Transcript") },
            modifier = Modifier.fillMaxWidth(),
        )
        OutlinedTextField(
            value = notes,
            onValueChange = {
                notes = it
                syncSidecar()
            },
            label = { Text("Notes") },
            modifier = Modifier.fillMaxWidth(),
        )
    }
}

@Composable
fun FileViewerPane(
    item: FfiItem,
    sourceText: String,
    cachedBlobBytes: ByteArray?,
    onSourceChange: (String) -> Unit,
    modifier: Modifier = Modifier,
) {
    val colors = LocalTypicaColors.current
    val context = LocalContext.current
    val model = remember(item.id) { FileViewerModel() }
    var filename by remember(item.id) { mutableStateOf("") }
    var notes by remember(item.id) { mutableStateOf("") }
    var loadVersion by remember(item.id) { mutableIntStateOf(0) }

    LaunchedEffect(item.id, sourceText, cachedBlobBytes) {
        model.load(
            item = item,
            cachedBlobBytes = cachedBlobBytes,
            cacheDir = context.cacheDir,
            contentOverride = sourceText,
        )
        filename = model.filename
        notes = model.notesText
        loadVersion += 1
    }

    val activePreviewKind = remember(loadVersion) { model.previewKind }
    val activeMimeType = remember(loadVersion) { model.mimeType }
    val activeByteSize = remember(loadVersion) { model.byteSize }
    val activeCsvData = remember(loadVersion) { model.csvData }
    val activeTextPreview = remember(loadVersion) { model.textPreview }
    val activeLocalFile = remember(loadVersion) { model.localFile }

    fun syncSidecar() {
        model.filename = filename
        model.notesText = notes
        onSourceChange(model.serializedContentInline())
    }

    Column(
        modifier = modifier.fillMaxSize(),
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Text(
            text = "${activePreviewKind.name} · $activeMimeType · $activeByteSize bytes",
            style = MaterialTheme.typography.labelMedium,
            color = colors.fgMuted,
        )
        OutlinedTextField(
            value = filename,
            onValueChange = {
                filename = it
                syncSidecar()
            },
            label = { Text("Filename") },
            singleLine = true,
            modifier = Modifier.fillMaxWidth(),
        )

        when (activePreviewKind) {
            FilePreviewKind.CSV -> {
                val csv = activeCsvData
                if (csv != null) {
                    LazyColumn(
                        modifier = Modifier
                            .fillMaxWidth()
                            .weight(1f)
                            .background(colors.bgSecondary, RoundedCornerShape(10.dp))
                            .padding(8.dp),
                        verticalArrangement = Arrangement.spacedBy(4.dp),
                    ) {
                        item {
                            Text(
                                text = csv.headers.joinToString(" | "),
                                fontFamily = FontFamily.Monospace,
                                fontWeight = FontWeight.Bold,
                                style = MaterialTheme.typography.bodySmall,
                                color = colors.fgPrimary,
                            )
                            HorizontalDivider(color = colors.border)
                        }
                        items(csv.rows) { row ->
                            Text(
                                text = row.joinToString(" | "),
                                fontFamily = FontFamily.Monospace,
                                style = MaterialTheme.typography.bodySmall,
                                color = colors.fgSecondary,
                            )
                        }
                    }
                }
            }
            FilePreviewKind.TEXT -> {
                Text(
                    text = activeTextPreview.orEmpty(),
                    fontFamily = FontFamily.Monospace,
                    style = MaterialTheme.typography.bodySmall,
                    color = colors.fgPrimary,
                    modifier = Modifier
                        .fillMaxWidth()
                        .weight(1f)
                        .background(colors.bgSecondary, RoundedCornerShape(10.dp))
                        .verticalScroll(rememberScrollState())
                        .padding(10.dp),
                )
            }
            FilePreviewKind.PDF, FilePreviewKind.BINARY -> {
                Text(
                    text = "Local file: ${activeLocalFile?.name ?: "Metadata only (blob pending cache)"}",
                    style = MaterialTheme.typography.bodySmall,
                    color = colors.fgSecondary,
                    modifier = Modifier
                        .fillMaxWidth()
                        .background(colors.bgSecondary, RoundedCornerShape(10.dp))
                        .padding(12.dp),
                )
            }
        }

        OutlinedTextField(
            value = notes,
            onValueChange = {
                notes = it
                syncSidecar()
            },
            label = { Text("Notes") },
            modifier = Modifier.fillMaxWidth(),
        )
    }
}
