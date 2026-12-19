package io.damao.typica

import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.TextRange
import io.damao.typica.data.TypicaRepository
import io.damao.typica.state.EditorFindMatch
import io.damao.typica.viewers.FilePreviewKind
import io.damao.typica.viewers.FileViewerModel
import io.damao.typica.viewers.HtmlSandboxPolicy
import io.damao.typica.viewers.HtmlViewerMode
import io.damao.typica.viewers.HtmlViewerModel
import io.damao.typica.viewers.ImageViewerModel
import io.damao.typica.viewers.JsonTreeBuilder
import io.damao.typica.viewers.JsonTreeNode
import io.damao.typica.viewers.JsonValueKind
import io.damao.typica.viewers.JsonViewerModel
import io.damao.typica.viewers.JsonlFilterOperator
import io.damao.typica.viewers.JsonlViewerMode
import io.damao.typica.viewers.JsonlViewerModel
import io.damao.typica.viewers.LinkViewerMode
import io.damao.typica.viewers.LinkViewerModel
import io.damao.typica.viewers.MediaViewerModel
import io.damao.typica.viewers.StructuredViewerFindSupport
import io.damao.typica.viewers.StructuredViewerMode
import io.damao.typica.viewers.XmlTreeBuilder
import io.damao.typica.viewers.XmlViewerMode
import io.damao.typica.viewers.XmlViewerModel
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import uniffi.typica_ffi.FfiItemKind
import java.io.File
import javax.xml.XMLConstants
import javax.xml.parsers.DocumentBuilder
import javax.xml.parsers.DocumentBuilderFactory
import javax.xml.parsers.ParserConfigurationException

class MultiFormatViewersTest {

    @get:Rule
    val tempFolder = TemporaryFolder()

    @Test
    fun jsonViewerBuildsTreeEvaluatesJsonPathAndFormats() {
        val model = JsonViewerModel()
        val sample = "{\"project\":\"Typica\",\"items\":[{\"id\":1,\"ok\":true},{\"id\":2,\"ok\":false}],\"empty\":null}"
        model.load(sample)

        assertTrue(model.isValid)
        assertNull(model.validationError)
        assertEquals(1, model.treeNodes.size)
        val root = model.treeNodes.first()
        assertEquals(JsonValueKind.OBJECT, root.valueKind)
        assertEquals(3, root.children.size)

        model.jsonPathQuery = "$.items[0].id"
        model.evaluateQuery(sample)
        assertNull(model.jsonPathError)
        assertTrue(model.jsonPathResult.contains("1"))

        val pretty = model.formatSource(sample, pretty = true)
        assertNotNull(pretty)
        assertTrue(pretty!!.contains("\n"))

        val itemsNode = root.children.first { it.key == "items" }
        model.toggleNode(itemsNode.id)
        assertTrue(itemsNode.id in model.expandedNodeIds)
        model.collapseAll()
        assertEquals(setOf(JsonTreeBuilder.ROOT_NODE_ID), model.expandedNodeIds)

        model.load("{broken")
        assertFalse(model.isValid)
        assertNotNull(model.validationError)
    }

    @Test
    fun jsonViewerUsesUnambiguousNodeIdsAndIndependentExpansionForCollidingKeys() {
        val scalarCollision = JsonViewerModel()
        scalarCollision.load("{\"a.b\":1,\"a\":{\"b\":2}}")
        assertTrue(scalarCollision.isValid)
        val scalarRoot = scalarCollision.treeNodes.single()
        val flatAb = scalarRoot.children.first { it.key == "a.b" }
        val objA = scalarRoot.children.first { it.key == "a" }
        val nestedB = objA.children.first { it.key == "b" }
        assertTrue(flatAb.id != nestedB.id)

        val expandableModel = JsonViewerModel()
        expandableModel.load("{\"a.b\":{\"leaf\":1},\"a\":{\"b\":{\"leaf\":2}},\"a/b\":[10],\"a~1b\":{\"x\":3},\"a[0]\":4}")
        assertTrue(expandableModel.isValid)

        val allIds = mutableListOf<String>()
        fun collectIds(node: JsonTreeNode) {
            allIds.add(node.id)
            node.children.forEach { collectIds(it) }
        }
        collectIds(expandableModel.treeNodes.single())
        assertEquals(allIds.size, allIds.toSet().size)

        val root = expandableModel.treeNodes.single()
        val dottedKeyNode = root.children.first { it.key == "a.b" }
        val nestedParentNode = root.children.first { it.key == "a" }
        val nestedChildNode = nestedParentNode.children.first { it.key == "b" }
        val slashNode = root.children.first { it.key == "a/b" }
        val tildeOneNode = root.children.first { it.key == "a~1b" }
        assertTrue(dottedKeyNode.id != nestedChildNode.id)
        assertTrue(slashNode.id != tildeOneNode.id)

        expandableModel.toggleNode(dottedKeyNode.id)
        assertTrue(dottedKeyNode.id in expandableModel.expandedNodeIds)
        assertFalse(nestedChildNode.id in expandableModel.expandedNodeIds)

        expandableModel.toggleNode(nestedChildNode.id)
        assertTrue(dottedKeyNode.id in expandableModel.expandedNodeIds)
        assertTrue(nestedChildNode.id in expandableModel.expandedNodeIds)

        expandableModel.toggleNode(dottedKeyNode.id)
        assertFalse(dottedKeyNode.id in expandableModel.expandedNodeIds)
        assertTrue(nestedChildNode.id in expandableModel.expandedNodeIds)
    }

    @Test
    fun jsonlViewerPaginatesFiltersAndStreamsLargeFilesViaRustByteIndex() {
        val model = JsonlViewerModel(initialPageSize = 2uL)
        val inline = listOf(
            "{\"id\":1,\"user\":{\"name\":\"Alice\"},\"score\":90}",
            "{\"id\":2,\"user\":{\"name\":\"Bob\"},\"score\":70}",
            "{\"id\":3,\"user\":{\"name\":\"Carol\"},\"score\":95}",
        ).joinToString("\n")
        model.loadInline(inline)

        assertEquals(3uL, model.totalLines)
        assertEquals(3uL, model.matchedRows)
        assertEquals(2, model.rows.size)
        assertTrue(model.displayedColumns.contains("user.name"))
        assertTrue(model.canGoNext)

        model.nextPage()
        assertEquals(1, model.rows.size)
        assertEquals("Carol", model.rows.first().cells["user.name"])
        assertTrue(model.canGoPrevious)

        model.applyFilter(field = "score", op = JsonlFilterOperator.GTE, value = "90", projectedFields = listOf("user.name"))
        assertEquals(2uL, model.matchedRows)
        assertEquals(listOf("user.name"), model.displayedColumns)

        val jsonlFile = File(tempFolder.newFolder("jsonl"), "events.jsonl")
        jsonlFile.writeText((1..5).joinToString("\n") { idx -> "{\"seq\":$idx,\"label\":\"row-$idx\"}" })
        val fileModel = JsonlViewerModel(initialPageSize = 2uL)
        fileModel.loadFile(jsonlFile.absolutePath)
        assertTrue(fileModel.isFileBacked)
        assertEquals(5uL, fileModel.totalLines)
        assertEquals(2, fileModel.rows.size)
        assertEquals(3, fileModel.totalPages)
    }

    @Test
    fun xmlViewerBuildsDomTreeQueriesXPathAndDetectsSvg() {
        val model = XmlViewerModel()
        val xml = "<workspace name=\"typica\"><note id=\"n1\">Hello</note><note id=\"n2\">World</note></workspace>"
        model.load(xml, mimeType = "application/xml")

        assertNull(model.parseError)
        assertNotNull(model.rootNode)
        assertEquals("workspace", model.rootNode!!.tag)
        assertEquals(2, model.rootNode!!.children.size)
        assertFalse(model.isSvg)

        model.xpathQuery = "//note"
        model.evaluateXPath(xml)
        assertNull(model.xpathError)
        assertEquals(2, model.xpathResults.size)

        val svg = "<svg viewBox=\"0 0 100 100\"><circle cx=\"50\" cy=\"50\" r=\"40\"/></svg>"
        model.load(svg, mimeType = "image/svg+xml")
        assertTrue(model.isSvg)
        val svgHtml = model.svgPreviewDocument(svg)
        assertTrue(svgHtml.contains("Content-Security-Policy"))
        assertTrue(svgHtml.contains("<circle"))
    }

    @Test
    fun xmlTreeBuilderHardensParserWithoutFeatureSecureProcessingAndRejectsDoctypeEntities() {
        val delegate = DocumentBuilderFactory.newInstance()
        val seenFeatures = mutableListOf<String>()
        val androidLikeFactory = object : DocumentBuilderFactory() {
            override fun newDocumentBuilder(): DocumentBuilder = delegate.newDocumentBuilder()
            override fun setNamespaceAware(awareness: Boolean) {
                super.setNamespaceAware(awareness)
                delegate.isNamespaceAware = awareness
            }
            override fun setValidating(validating: Boolean) {
                super.setValidating(validating)
                delegate.isValidating = validating
            }
            override fun setExpandEntityReferences(expandEntityRef: Boolean) {
                super.setExpandEntityReferences(expandEntityRef)
                delegate.isExpandEntityReferences = expandEntityRef
            }
            override fun setAttribute(name: String?, value: Any?) {
                delegate.setAttribute(name, value)
            }
            override fun getAttribute(name: String?): Any = delegate.getAttribute(name)
            override fun setFeature(name: String?, value: Boolean) {
                if (name != null) {
                    seenFeatures.add(name)
                }
                if (name == XMLConstants.FEATURE_SECURE_PROCESSING) {
                    throw ParserConfigurationException(name)
                }
                if (name != "http://xml.org/sax/features/namespaces" &&
                    name != "http://xml.org/sax/features/validation"
                ) {
                    throw ParserConfigurationException(name ?: "unsupported")
                }
                delegate.setFeature(name, value)
            }
            override fun getFeature(name: String?): Boolean = delegate.getFeature(name)
        }

        val parsed = XmlTreeBuilder.build(
            "<workspace id=\"1\"><note>Safe &amp; sound</note></workspace>",
            factory = androidLikeFactory,
        )
        assertEquals("workspace", parsed.tag)
        assertEquals("Safe & sound", parsed.children.single().text)
        assertFalse(seenFeatures.contains(XMLConstants.FEATURE_SECURE_PROCESSING))

        var xxeRejected = false
        try {
            XmlTreeBuilder.build(
                "<!DOCTYPE note [<!ENTITY xxe SYSTEM \"file:///etc/passwd\">]><note>&xxe;</note>",
                factory = androidLikeFactory,
            )
        } catch (_: IllegalArgumentException) {
            xxeRejected = true
        }
        assertTrue(xxeRejected)

        val model = XmlViewerModel()
        model.load("<!DOCTYPE note SYSTEM \"https://example.com/note.dtd\"><note>x</note>")
        assertNull(model.rootNode)
        assertNotNull(model.parseError)

        model.load("<root><!-- <!DOCTYPE ignored> --><data><![CDATA[<!DOCTYPE literal>]]></data></root>")
        assertNull(model.parseError)
        assertEquals("root", model.rootNode?.tag)
        assertEquals("<!DOCTYPE literal>", model.rootNode?.children?.single()?.text)
    }

    @Test
    fun htmlViewerSandboxDisablesJavaScriptAndBlocksExternalNavigationByDefault() {
        val model = HtmlViewerModel()
        val policy = model.sandboxPolicy
        assertFalse(policy.javaScriptEnabled)
        assertFalse(policy.allowExternalNavigation)

        assertTrue(policy.shouldAllowNavigation(url = "about:blank", hasUserGesture = false))
        assertTrue(policy.shouldAllowNavigation(url = "data:text/html;charset=utf-8,<h1>Hi</h1>", hasUserGesture = false))
        assertFalse(policy.shouldAllowNavigation(url = "https://example.com", hasUserGesture = true))
        assertFalse(policy.shouldAllowNavigation(url = "http://example.com", hasUserGesture = false))
        assertFalse(policy.shouldAllowNavigation(url = "file:///etc/passwd", hasUserGesture = false))
        assertFalse(policy.shouldAllowNavigation(url = "javascript:alert(1)", hasUserGesture = false))

        val custom = HtmlSandboxPolicy(javaScriptEnabled = false, allowExternalNavigation = true)
        assertTrue(custom.shouldAllowNavigation(url = "https://example.com", hasUserGesture = true))
    }

    @Test
    fun linkViewerParsesCardSnapshotExtractsLinksAndRoundTripsJson() {
        val model = LinkViewerModel()
        val payload = "{\"url\":\"https://typica.dev/docs\",\"site_name\":\"typica.dev\",\"notes\":\"See [[arch-spec]]\",\"snapshot_html\":\"<article><p>Offline</p></article>\",\"custom_flag\":true}"
        model.load(contentInline = payload, tags = listOf("docs"))

        assertEquals("https://typica.dev/docs", model.urlString)
        assertEquals("typica.dev", model.siteName)
        assertTrue(model.hasOfflineSnapshot)
        assertEquals("https://typica.dev/docs", model.openableUrl)
        assertEquals(1, model.extractedLinks.size)
        assertEquals("arch-spec", model.extractedLinks.first().targetId)

        model.addTag("offline")
        assertEquals(listOf("docs", "offline"), model.tags)
        val serialized = model.serializedContentInline()
        assertTrue(serialized.contains("custom_flag"))
        assertTrue(serialized.contains("snapshot_html"))

        val unsafe = LinkViewerModel()
        unsafe.load(contentInline = "{\"url\":\"javascript:alert(1)\"}", tags = emptyList())
        assertNull(unsafe.openableUrl)
    }

    @Test
    fun mediaImageAndFileViewersHydrateCachedBlobsAndValidateUrls() {
        val blobsDir = tempFolder.newFolder("blobs-viewers").absolutePath
        TypicaRepository.openInMemory(blobsDir).use { repo ->
            val audioBytes = byteArrayOf(1, 2, 3, 4, 5)
            val sha = repo.registerLocalBlob("audio/m4a", audioBytes, pinned = true)
            val audioItem = repo.createItemWithBlob(
                title = "Voice Memo",
                content = "{\"url\":\"http://remote.example.com/clip.m4a\",\"transcript\":\"[00:12] First line\"}",
                kind = FfiItemKind.AUDIO,
                blobSha256 = sha,
                mimeType = "audio/m4a",
            )

            val media = MediaViewerModel(FfiItemKind.AUDIO)
            assertFalse(media.loadState.value.isLoaded)
            assertNull(media.loadState.value.playbackUriString)
            media.load(
                item = audioItem.item,
                cachedBlobBytes = repo.getCachedBlob(sha),
                cacheDir = tempFolder.newFolder("media-cache"),
            )
            assertTrue(media.loadState.value.isLoaded)
            assertEquals(media.playbackUriString, media.loadState.value.playbackUriString)
            assertTrue(media.loadState.value.isUsingLocalCache)
            assertTrue(media.isUsingLocalCache)
            assertNotNull(media.playbackUriString)
            assertTrue(media.playbackUriString!!.startsWith("file:"))
            assertEquals(1, media.segments.size)
            assertEquals(12.0, media.segments.first().timestampSeconds, 0.01)

            media.seek(65.0)
            media.insertTimestampAtCurrentTime()
            assertTrue(media.transcriptText.contains("[01:05]"))

            val remoteCleartext = MediaViewerModel(FfiItemKind.VIDEO)
            val remoteItem = repo.createItem(
                title = "Remote Video",
                content = "{\"url\":\"http://untrusted.example.com/video.mp4\"}",
                kind = FfiItemKind.VIDEO,
            )
            remoteCleartext.load(item = remoteItem.item, cachedBlobBytes = null, cacheDir = tempFolder.newFolder("media-cache-2"))
            assertNull(remoteCleartext.playbackUriString)
            assertNotNull(remoteCleartext.playbackError)

            val img = ImageViewerModel()
            val imgItem = repo.createItemWithBlob(
                title = "Diagram",
                content = "{\"caption\":\"System overview\",\"alt\":\"Arch\"}",
                kind = FfiItemKind.IMAGE,
                blobSha256 = sha,
                mimeType = "image/png",
            )
            img.load(item = imgItem.item, cachedBlobBytes = audioBytes)
            assertEquals("System overview", img.caption)
            assertEquals("Arch", img.altText)
            img.zoomIn()
            assertTrue(img.zoomScale > 1.0f)
            img.resetZoom()
            assertEquals(1.0f, img.zoomScale, 0.001f)

            val fileModel = FileViewerModel()
            val csvItem = repo.createItem(
                title = "metrics.csv",
                content = "name,score\nalpha,10\nbeta,20",
                kind = FfiItemKind.FILE,
            )
            fileModel.load(item = csvItem.item, cachedBlobBytes = "name,score\nalpha,10\nbeta,20".toByteArray(), mimeTypeOverride = "text/csv")
            assertEquals(FilePreviewKind.CSV, fileModel.previewKind)
            assertEquals(listOf("name", "score"), fileModel.csvData?.headers)
            assertEquals(2, fileModel.csvData?.rows?.size)
        }
    }

    @Test
    fun structuredViewerFindSupportHighlightsSelectsAutoSwitchesAndComputesScrollTarget() {
        val text = "{\"alpha\":1,\"beta\":\"alpha\"}"
        val matches = listOf(
            EditorFindMatch(start = 2, end = 7),
            EditorFindMatch(start = 19, end = 24),
            EditorFindMatch(start = 24, end = 99),
        )
        val inactiveColor = Color(0x330066FF)
        val activeColor = Color(0x770066FF)
        val annotated = StructuredViewerFindSupport.buildHighlightedAnnotatedString(
            text = text,
            matches = matches,
            activeMatchIndex = 1,
            inactiveColor = inactiveColor,
            activeColor = activeColor,
        )
        assertEquals(text, annotated.text)
        assertEquals(3, annotated.spanStyles.size)
        assertEquals(2, annotated.spanStyles[0].start)
        assertEquals(7, annotated.spanStyles[0].end)
        assertEquals(inactiveColor, annotated.spanStyles[0].item.background)
        assertEquals(19, annotated.spanStyles[1].start)
        assertEquals(24, annotated.spanStyles[1].end)
        assertEquals(activeColor, annotated.spanStyles[1].item.background)
        assertEquals(24, annotated.spanStyles[2].start)
        assertEquals(text.length, annotated.spanStyles[2].end)

        assertEquals(TextRange(19, 24), StructuredViewerFindSupport.resolveActiveSelection(text.length, matches, 1))
        assertNull(StructuredViewerFindSupport.resolveActiveSelection(text.length, matches, null))
        assertNull(StructuredViewerFindSupport.resolveActiveSelection(text.length, emptyList(), 0))

        assertFalse(StructuredViewerFindSupport.shouldAutoSwitchToSource(emptyList(), null))
        assertFalse(StructuredViewerFindSupport.shouldAutoSwitchToSource(matches, null))
        assertTrue(StructuredViewerFindSupport.shouldAutoSwitchToSource(matches, 1))

        assertEquals(
            StructuredViewerMode.SOURCE,
            StructuredViewerFindSupport.resolveJsonModeForFind(StructuredViewerMode.TREE, hasActiveMatch = true),
        )
        assertEquals(
            StructuredViewerMode.SPLIT,
            StructuredViewerFindSupport.resolveJsonModeForFind(StructuredViewerMode.SPLIT, hasActiveMatch = true),
        )
        assertEquals(
            StructuredViewerMode.TREE,
            StructuredViewerFindSupport.resolveJsonModeForFind(StructuredViewerMode.TREE, hasActiveMatch = false),
        )
        assertEquals(
            JsonlViewerMode.SOURCE,
            StructuredViewerFindSupport.resolveJsonlModeForFind(JsonlViewerMode.TABLE, hasActiveMatch = true),
        )
        assertEquals(
            XmlViewerMode.SOURCE,
            StructuredViewerFindSupport.resolveXmlModeForFind(XmlViewerMode.SVG_PREVIEW, hasActiveMatch = true),
        )
        assertEquals(
            HtmlViewerMode.SOURCE,
            StructuredViewerFindSupport.resolveHtmlModeForFind(HtmlViewerMode.PREVIEW, hasActiveMatch = true),
        )
        assertEquals(
            HtmlViewerMode.SPLIT,
            StructuredViewerFindSupport.resolveHtmlModeForFind(HtmlViewerMode.SPLIT, hasActiveMatch = true),
        )
        assertEquals(
            LinkViewerMode.RAW,
            StructuredViewerFindSupport.resolveLinkModeForFind(LinkViewerMode.CARD, hasActiveMatch = true),
        )

        assertNull(
            StructuredViewerFindSupport.computeRevealScrollOffset(
                lineTopPx = 120f,
                lineBottomPx = 148f,
                currentScrollPx = 100,
                viewportHeightPx = 300,
                maxScrollPx = 1000,
            )
        )
        assertEquals(
            400,
            StructuredViewerFindSupport.computeRevealScrollOffset(
                lineTopPx = 500f,
                lineBottomPx = 528f,
                currentScrollPx = 0,
                viewportHeightPx = 300,
                maxScrollPx = 1000,
            )
        )
        assertEquals(
            0,
            StructuredViewerFindSupport.computeRevealScrollOffset(
                lineTopPx = 20f,
                lineBottomPx = 48f,
                currentScrollPx = 250,
                viewportHeightPx = 300,
                maxScrollPx = 1000,
            )
        )
    }

    @Test
    fun structuredViewerFindSupportDefersRevealUntilLayoutMatchesCurrentSourceText() {
        val oldText = "hit\nline two\nline three\ntarget match near end and trailing context"
        val insertedLinesText = "replacement\nwith extra\nlines\nline two\nline three\ntarget match near end and trailing context"
        val nextMatchOffset = insertedLinesText.indexOf("target")
        assertTrue(nextMatchOffset <= oldText.length)

        assertFalse(
            StructuredViewerFindSupport.isLayoutReadyForReveal(
                layoutText = oldText,
                sourceText = insertedLinesText,
                lineCount = 4,
                targetOffset = nextMatchOffset,
                findRevealToken = 5L,
                scrolledRevealToken = 4L,
            )
        )
        assertTrue(
            StructuredViewerFindSupport.isLayoutReadyForReveal(
                layoutText = insertedLinesText,
                sourceText = insertedLinesText,
                lineCount = 6,
                targetOffset = nextMatchOffset,
                findRevealToken = 5L,
                scrolledRevealToken = 4L,
            )
        )
        assertFalse(
            StructuredViewerFindSupport.isLayoutReadyForReveal(
                layoutText = insertedLinesText,
                sourceText = insertedLinesText,
                lineCount = 6,
                targetOffset = nextMatchOffset,
                findRevealToken = 5L,
                scrolledRevealToken = 5L,
            )
        )
        assertFalse(
            StructuredViewerFindSupport.isLayoutReadyForReveal(
                layoutText = "alpha\nbeta",
                sourceText = "gamma\nbeta",
                lineCount = 2,
                targetOffset = 6,
                findRevealToken = 2L,
                scrolledRevealToken = 1L,
            )
        )
        assertFalse(
            StructuredViewerFindSupport.isLayoutReadyForReveal(
                layoutText = null,
                sourceText = insertedLinesText,
                lineCount = 6,
                targetOffset = nextMatchOffset,
                findRevealToken = 5L,
                scrolledRevealToken = 4L,
            )
        )
        assertFalse(
            StructuredViewerFindSupport.isLayoutReadyForReveal(
                layoutText = insertedLinesText,
                sourceText = insertedLinesText,
                lineCount = 0,
                targetOffset = nextMatchOffset,
                findRevealToken = 5L,
                scrolledRevealToken = 4L,
            )
        )
        assertFalse(
            StructuredViewerFindSupport.isLayoutReadyForReveal(
                layoutText = insertedLinesText,
                sourceText = insertedLinesText,
                lineCount = 6,
                targetOffset = insertedLinesText.length + 1,
                findRevealToken = 5L,
                scrolledRevealToken = 4L,
            )
        )
        assertFalse(
            StructuredViewerFindSupport.isLayoutReadyForReveal(
                layoutText = insertedLinesText,
                sourceText = insertedLinesText,
                lineCount = 6,
                targetOffset = nextMatchOffset,
                findRevealToken = 0L,
                scrolledRevealToken = 0L,
            )
        )
    }
}
