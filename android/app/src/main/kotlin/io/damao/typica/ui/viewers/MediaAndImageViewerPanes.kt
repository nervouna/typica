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
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Image
import androidx.compose.material.icons.filled.PlayArrow
import androidx.compose.material3.Button
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.FilterChip
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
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
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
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
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.media3.common.MediaItem
import androidx.media3.common.PlaybackException
import androidx.media3.common.Player
import androidx.media3.exoplayer.ExoPlayer
import androidx.media3.ui.PlayerView
import io.damao.typica.data.BlobThumbnailLoadResult
import io.damao.typica.ui.theme.LocalTypicaColors
import io.damao.typica.viewers.FilePreviewKind
import io.damao.typica.viewers.FileViewerModel
import io.damao.typica.viewers.ImageViewerModel
import io.damao.typica.viewers.MediaViewerModel
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import uniffi.typica_ffi.FfiItem
import uniffi.typica_ffi.FfiItemKind

@Composable
fun ImageViewerPane(
    item: FfiItem,
    sourceText: String,
    cachedBlobBytes: ByteArray?,
    onSourceChange: (String) -> Unit,
    readOnly: Boolean = false,
    modifier: Modifier = Modifier,
    thumbnailLoader: suspend (String) -> BlobThumbnailLoadResult? = { null },
    remoteBlobFetcher: (suspend (String, Boolean) -> ByteArray)? = null,
) {
    val colors = LocalTypicaColors.current
    val scope = rememberCoroutineScope()
    val model = remember(item.id) { ImageViewerModel() }
    val loadState by model.loadState.collectAsStateWithLifecycle()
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

    LaunchedEffect(item.id, item.blobSha256) {
        model.loadThumbnail(item, thumbnailLoader)
    }

    val fullBitmap = remember(item.id, loadState.imageBytes) {
        loadState.imageBytes?.let { bytes ->
            runCatching { BitmapFactory.decodeByteArray(bytes, 0, bytes.size)?.asImageBitmap() }.getOrNull()
        }
    }

    val thumbBitmap = remember(item.id, loadState.thumbnailBytes) {
        loadState.thumbnailBytes?.let { bytes ->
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
            val renderedBitmap = fullBitmap ?: thumbBitmap
            if (renderedBitmap != null) {
                Image(
                    bitmap = renderedBitmap,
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
                Column(
                    modifier = Modifier.padding(16.dp),
                    horizontalAlignment = Alignment.CenterHorizontally,
                    verticalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    Icon(
                        imageVector = Icons.Default.Image,
                        contentDescription = null,
                        tint = colors.fgMuted,
                        modifier = Modifier.size(36.dp),
                    )
                    Text(
                        text = sourceUrl ?: "Image blob not cached locally (${item.mimeType})",
                        style = MaterialTheme.typography.bodySmall,
                        color = colors.fgMuted,
                    )
                    if (loadState.isLoadingThumbnail || loadState.isFetchingFullImage) {
                        CircularProgressIndicator(
                            modifier = Modifier.size(20.dp),
                            color = colors.accent,
                        )
                    }
                }
            }
        }

        if (fullBitmap == null && item.blobSha256 != null && remoteBlobFetcher != null) {
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                OutlinedButton(
                    enabled = !loadState.isFetchingFullImage,
                    onClick = {
                        scope.launch {
                            model.fetchFullImage(item, remoteBlobFetcher)
                        }
                    },
                ) {
                    Text(if (loadState.isFetchingFullImage) "Downloading..." else "Download Full Image")
                }
                if (thumbBitmap != null) {
                    Text(
                        text = "Showing thumbnail preview",
                        style = MaterialTheme.typography.labelSmall,
                        color = colors.fgMuted,
                    )
                }
            }
        }

        loadState.fetchError?.let { err ->
            Text(text = err, color = colors.error, style = MaterialTheme.typography.bodySmall)
        }

        OutlinedTextField(
            value = caption,
            onValueChange = {
                if (!readOnly) {
                    caption = it
                    syncSidecar()
                }
            },
            readOnly = readOnly,
            label = { Text("Caption") },
            modifier = Modifier.fillMaxWidth(),
        )
        OutlinedTextField(
            value = altText,
            onValueChange = {
                if (!readOnly) {
                    altText = it
                    syncSidecar()
                }
            },
            readOnly = readOnly,
            label = { Text("Alt Text") },
            modifier = Modifier.fillMaxWidth(),
        )
        OutlinedTextField(
            value = ocrText,
            onValueChange = {
                if (!readOnly) {
                    ocrText = it
                    syncSidecar()
                }
            },
            readOnly = readOnly,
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
    readOnly: Boolean = false,
    modifier: Modifier = Modifier,
    thumbnailLoader: suspend (String) -> BlobThumbnailLoadResult? = { null },
    remoteBlobFetcher: (suspend (String, Boolean) -> ByteArray)? = null,
) {
    val colors = LocalTypicaColors.current
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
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

    LaunchedEffect(item.id, item.blobSha256) {
        model.loadPosterThumbnail(item, thumbnailLoader)
    }

    val posterBitmap = remember(item.id, loadState.posterBytes) {
        loadState.posterBytes?.let { bytes ->
            runCatching { BitmapFactory.decodeByteArray(bytes, 0, bytes.size)?.asImageBitmap() }.getOrNull()
        }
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
        if (item.kind == FfiItemKind.AUDIO && posterBitmap != null) {
            Image(
                bitmap = posterBitmap,
                contentDescription = item.title,
                contentScale = ContentScale.Fit,
                modifier = Modifier
                    .fillMaxWidth()
                    .height(180.dp)
                    .clip(RoundedCornerShape(10.dp))
                    .background(colors.bgSecondary),
            )
        }

        if (item.kind == FfiItemKind.VIDEO && exoPlayer != null) {
            Box(
                modifier = Modifier
                    .fillMaxWidth()
                    .height(220.dp)
                    .clip(RoundedCornerShape(10.dp)),
            ) {
                AndroidView(
                    modifier = Modifier.fillMaxSize(),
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
                if (!isPlaying && currentSeconds == 0.0 && posterBitmap != null) {
                    Image(
                        bitmap = posterBitmap,
                        contentDescription = item.title,
                        contentScale = ContentScale.Fit,
                        modifier = Modifier
                            .fillMaxSize()
                            .background(colors.bgSecondary),
                    )
                }
            }
        } else if (exoPlayer == null) {
            Box(
                modifier = Modifier
                    .fillMaxWidth()
                    .height(200.dp)
                    .clip(RoundedCornerShape(10.dp))
                    .background(colors.bgSecondary),
                contentAlignment = Alignment.Center,
            ) {
                if (posterBitmap != null) {
                    Image(
                        bitmap = posterBitmap,
                        contentDescription = item.title,
                        contentScale = ContentScale.Fit,
                        modifier = Modifier.fillMaxSize(),
                    )
                } else {
                    Column(
                        modifier = Modifier.padding(16.dp),
                        horizontalAlignment = Alignment.CenterHorizontally,
                        verticalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        Icon(
                            imageVector = Icons.Default.PlayArrow,
                            contentDescription = null,
                            tint = colors.fgMuted,
                            modifier = Modifier.size(36.dp),
                        )
                        Text(
                            text = if (item.kind == FfiItemKind.AUDIO) {
                                "Audio stream unavailable locally"
                            } else {
                                "Video stream unavailable locally"
                            },
                            style = MaterialTheme.typography.bodySmall,
                            color = colors.fgMuted,
                        )
                    }
                }
            }
            if (item.blobSha256 != null && remoteBlobFetcher != null) {
                OutlinedButton(
                    enabled = !loadState.isFetchingMediaBlob,
                    onClick = {
                        scope.launch {
                            model.fetchMediaBlob(
                                item = item,
                                cacheDir = context.cacheDir,
                                blobFetcher = remoteBlobFetcher,
                                pinned = true,
                            )
                            runtimeError = model.playbackError
                        }
                    },
                ) {
                    Text(if (loadState.isFetchingMediaBlob) "Downloading..." else "Download Media")
                }
            }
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

        (runtimeError ?: loadState.playbackError)?.let { err ->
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
                if (!readOnly) {
                    transcript = it
                    syncSidecar()
                }
            },
            readOnly = readOnly,
            label = { Text("Timestamped Transcript") },
            modifier = Modifier.fillMaxWidth(),
        )
        OutlinedTextField(
            value = notes,
            onValueChange = {
                if (!readOnly) {
                    notes = it
                    syncSidecar()
                }
            },
            readOnly = readOnly,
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
    readOnly: Boolean = false,
    modifier: Modifier = Modifier,
    remoteBlobFetcher: (suspend (String, Boolean) -> ByteArray)? = null,
) {
    val colors = LocalTypicaColors.current
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val model = remember(item.id) { FileViewerModel() }
    val loadState by model.loadState.collectAsStateWithLifecycle()
    var filename by remember(item.id) { mutableStateOf("") }
    var notes by remember(item.id) { mutableStateOf("") }

    LaunchedEffect(item.id, sourceText, cachedBlobBytes) {
        model.load(
            item = item,
            cachedBlobBytes = cachedBlobBytes,
            cacheDir = context.cacheDir,
            contentOverride = sourceText,
        )
        filename = model.filename
        notes = model.notesText
    }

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
            text = "${loadState.previewKind.name} · ${loadState.mimeType} · ${loadState.byteSize} bytes",
            style = MaterialTheme.typography.labelMedium,
            color = colors.fgMuted,
        )
        OutlinedTextField(
            value = filename,
            onValueChange = {
                if (!readOnly) {
                    filename = it
                    syncSidecar()
                }
            },
            readOnly = readOnly,
            label = { Text("Filename") },
            singleLine = true,
            modifier = Modifier.fillMaxWidth(),
        )

        if (loadState.byteSize == 0 && item.blobSha256 != null && remoteBlobFetcher != null) {
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                OutlinedButton(
                    enabled = !loadState.isFetchingBlob,
                    onClick = {
                        scope.launch {
                            model.fetchFileBlob(
                                item = item,
                                cacheDir = context.cacheDir,
                                blobFetcher = remoteBlobFetcher,
                            )
                        }
                    },
                ) {
                    Text(if (loadState.isFetchingBlob) "Downloading..." else "Download File")
                }
                if (loadState.isFetchingBlob) {
                    CircularProgressIndicator(
                        modifier = Modifier.size(20.dp),
                        color = colors.accent,
                    )
                }
            }
        }

        loadState.fetchError?.let { err ->
            Text(text = err, color = colors.error, style = MaterialTheme.typography.bodySmall)
        }

        when (loadState.previewKind) {
            FilePreviewKind.CSV -> {
                val csv = loadState.csvData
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
                    text = loadState.textPreview.orEmpty(),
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
                    text = "Local file: ${loadState.localFile?.name ?: "Metadata only (blob pending cache)"}",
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
                if (!readOnly) {
                    notes = it
                    syncSidecar()
                }
            },
            readOnly = readOnly,
            label = { Text("Notes") },
            modifier = Modifier.fillMaxWidth(),
        )
    }
}
