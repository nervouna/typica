package io.damao.typica.viewers

import org.w3c.dom.Element
import org.w3c.dom.Node
import org.xml.sax.InputSource
import org.xml.sax.SAXException
import uniffi.typica_ffi.queryXmlNodes
import java.io.StringReader
import javax.xml.parsers.DocumentBuilderFactory
import javax.xml.parsers.ParserConfigurationException

enum class XmlViewerMode(val title: String) {
    TREE("Tree"),
    SOURCE("Source"),
    SVG_PREVIEW("SVG Preview"),
}

data class XmlTreeNode(
    val id: String,
    val tag: String,
    val attributes: Map<String, String>,
    val text: String,
    val children: List<XmlTreeNode>,
)

data class XmlQueryResultNode(
    val id: String,
    val tag: String,
    val attributes: Map<String, String>,
    val text: String,
    val childrenCount: ULong,
)

object XmlTreeBuilder {
    fun build(
        xmlText: String,
        factory: DocumentBuilderFactory = DocumentBuilderFactory.newInstance(),
    ): XmlTreeNode {
        val trimmed = xmlText.trim()
        if (trimmed.isEmpty()) {
            throw IllegalArgumentException("Empty XML document")
        }
        rejectForbiddenDeclarations(trimmed)
        queryXmlNodes(trimmed, "/*")

        configureSecureFactory(factory)
        val builder = factory.newDocumentBuilder()
        builder.setEntityResolver { _, _ ->
            throw SAXException("External XML entities are disallowed")
        }
        val doc = builder.parse(InputSource(StringReader(trimmed)))
        val root = doc.documentElement ?: throw IllegalArgumentException("Missing XML root element")
        return convertElement(root, "", 0)
    }

    internal fun configureSecureFactory(factory: DocumentBuilderFactory) {
        factory.isNamespaceAware = false
        factory.isValidating = false
        factory.isExpandEntityReferences = false
        runCatching { factory.isXIncludeAware = false }
        val optionalFeatures = listOf(
            "http://apache.org/xml/features/disallow-doctype-decl" to true,
            "http://xml.org/sax/features/external-general-entities" to false,
            "http://xml.org/sax/features/external-parameter-entities" to false,
            "http://apache.org/xml/features/nonvalidating/load-external-dtd" to false,
        )
        for ((feature, enabled) in optionalFeatures) {
            try {
                factory.setFeature(feature, enabled)
            } catch (_: ParserConfigurationException) {
            }
        }
    }

    internal fun rejectForbiddenDeclarations(xml: String) {
        var i = 0
        val len = xml.length
        while (i < len) {
            when {
                xml.startsWith("<!--", i) -> {
                    val end = xml.indexOf("-->", i + 4)
                    i = if (end < 0) len else end + 3
                }
                xml.startsWith("<![CDATA[", i) -> {
                    val end = xml.indexOf("]]>", i + 9)
                    i = if (end < 0) len else end + 3
                }
                xml[i] == '<' -> {
                    if (matchesDeclarationKeyword(xml, i, "<!DOCTYPE")) {
                        throw IllegalArgumentException("DOCTYPE declarations are disallowed in XML")
                    }
                    if (matchesDeclarationKeyword(xml, i, "<!ENTITY")) {
                        throw IllegalArgumentException("ENTITY declarations are disallowed in XML")
                    }
                    i += 1
                    var quote: Char? = null
                    while (i < len) {
                        val ch = xml[i]
                        if (quote != null) {
                            if (ch == quote) {
                                quote = null
                            }
                        } else if (ch == '"' || ch == '\'') {
                            quote = ch
                        } else if (ch == '>') {
                            i += 1
                            break
                        }
                        i += 1
                    }
                }
                else -> i += 1
            }
        }
    }

    private fun matchesDeclarationKeyword(xml: String, index: Int, keyword: String): Boolean {
        if (!xml.regionMatches(index, keyword, 0, keyword.length, ignoreCase = true)) {
            return false
        }
        val nextIndex = index + keyword.length
        if (nextIndex >= xml.length) {
            return true
        }
        val next = xml[nextIndex]
        return next.isWhitespace() || next == '[' || next == '>' || next == '%'
    }

    private fun convertElement(element: Element, parentPath: String, siblingIndex: Int): XmlTreeNode {
        val tag = element.tagName
        val nodePath = "$parentPath/$tag[$siblingIndex]"
        val attrs = linkedMapOf<String, String>()
        val named = element.attributes
        for (i in 0 until named.length) {
            val attr = named.item(i)
            attrs[attr.nodeName] = attr.nodeValue ?: ""
        }

        val textBuf = StringBuilder()
        val children = mutableListOf<XmlTreeNode>()
        val nodes = element.childNodes
        var childIdx = 0
        for (i in 0 until nodes.length) {
            val child = nodes.item(i)
            when (child.nodeType) {
                Node.ELEMENT_NODE -> {
                    children.add(convertElement(child as Element, nodePath, childIdx))
                    childIdx += 1
                }
                Node.TEXT_NODE, Node.CDATA_SECTION_NODE -> {
                    textBuf.append(child.nodeValue ?: "")
                }
            }
        }

        return XmlTreeNode(
            id = nodePath,
            tag = tag,
            attributes = attrs,
            text = textBuf.toString().trim(),
            children = children,
        )
    }
}

class XmlViewerModel {
    var mode: XmlViewerMode = XmlViewerMode.TREE
    var rootNode: XmlTreeNode? = null
        private set
    var parseError: String? = null
        private set
    var xpathQuery: String = "//*"
    var xpathResults: List<XmlQueryResultNode> = emptyList()
        private set
    var xpathError: String? = null
        private set
    var expandedNodeIds: Set<String> = emptySet()
        private set
    var isSvg: Boolean = false
        private set

    fun load(text: String, mimeType: String = "application/xml") {
        val trimmed = text.trim()
        if (trimmed.isEmpty()) {
            rootNode = null
            parseError = null
            xpathResults = emptyList()
            xpathError = null
            isSvg = mimeType.lowercase().contains("svg")
            return
        }
        try {
            val root = XmlTreeBuilder.build(trimmed)
            rootNode = root
            parseError = null
            isSvg = mimeType.lowercase().contains("svg") || root.tag.equals("svg", ignoreCase = true)
            if (!isSvg && mode == XmlViewerMode.SVG_PREVIEW) {
                mode = XmlViewerMode.TREE
            }
            if (expandedNodeIds.isEmpty()) {
                expandedNodeIds = setOf(root.id)
            }
            evaluateXPath(trimmed)
        } catch (err: Throwable) {
            rootNode = null
            parseError = err.message ?: "Failed to parse XML"
            xpathResults = emptyList()
            isSvg = mimeType.lowercase().contains("svg")
        }
    }

    fun evaluateXPath(text: String) {
        val query = xpathQuery.trim()
        val trimmed = text.trim()
        if (query.isEmpty() || trimmed.isEmpty()) {
            xpathResults = emptyList()
            xpathError = null
            return
        }
        try {
            val matches = queryXmlNodes(trimmed, query)
            xpathResults = matches.mapIndexed { idx, node ->
                XmlQueryResultNode(
                    id = "$idx-${node.tag}",
                    tag = node.tag,
                    attributes = node.attributes,
                    text = node.text,
                    childrenCount = node.childrenCount,
                )
            }
            xpathError = null
        } catch (err: Throwable) {
            xpathResults = emptyList()
            xpathError = err.message ?: "XPath query failed"
        }
    }

    fun toggleNode(id: String) {
        expandedNodeIds = if (id in expandedNodeIds) {
            expandedNodeIds - id
        } else {
            expandedNodeIds + id
        }
    }

    fun expandAll() {
        val root = rootNode ?: return
        val ids = mutableSetOf<String>()
        fun collect(node: XmlTreeNode) {
            if (node.children.isNotEmpty()) {
                ids.add(node.id)
                node.children.forEach { collect(it) }
            }
        }
        collect(root)
        expandedNodeIds = ids
    }

    fun collapseAll() {
        val root = rootNode
        expandedNodeIds = if (root != null) setOf(root.id) else emptySet()
    }

    fun svgPreviewDocument(rawSvg: String): String {
        val csp = "<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; style-src 'unsafe-inline'; img-src data:;\">"
        val style = "<style>html,body{margin:0;padding:16px;display:flex;align-items:center;justify-content:center;min-height:100vh;background:transparent;}svg{max-width:100%;max-height:85vh;height:auto;}</style>"
        return "<!DOCTYPE html><html><head>$csp$style</head><body>$rawSvg</body></html>"
    }
}
