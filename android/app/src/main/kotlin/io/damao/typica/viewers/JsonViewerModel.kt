package io.damao.typica.viewers

import io.damao.typica.data.JsonValue
import io.damao.typica.data.TypicaJsonCodec
import uniffi.typica_ffi.applyJsonPatchJson
import uniffi.typica_ffi.evaluateJsonpathJson
import uniffi.typica_ffi.formatJson
import uniffi.typica_ffi.validateJson

enum class StructuredViewerMode(val title: String) {
    TREE("Tree"),
    SOURCE("Source"),
    SPLIT("Split"),
}

enum class JsonValueKind {
    OBJECT,
    ARRAY,
    STRING,
    NUMBER,
    BOOL,
    NULL,
}

data class JsonTreeNode(
    val id: String,
    val key: String,
    val valueKind: JsonValueKind,
    val summary: String,
    val rawScalar: String? = null,
    val children: List<JsonTreeNode> = emptyList(),
)

object JsonTreeBuilder {
    const val ROOT_NODE_ID = "$"

    fun escapePointerSegment(key: String): String {
        return key.replace("~", "~0").replace("/", "~1")
    }

    fun objectChildId(parentId: String, key: String): String {
        return "$parentId/o:${escapePointerSegment(key)}"
    }

    fun arrayChildId(parentId: String, index: Int): String {
        return "$parentId/a:$index"
    }

    fun build(jsonText: String): List<JsonTreeNode> {
        val trimmed = jsonText.trim()
        if (trimmed.isEmpty()) {
            return emptyList()
        }
        validateJson(trimmed)
        val parsed = TypicaJsonCodec.parse(trimmed)
        return listOf(buildNode(key = ROOT_NODE_ID, path = ROOT_NODE_ID, value = parsed))
    }

    private fun buildNode(key: String, path: String, value: JsonValue): JsonTreeNode {
        return when (value) {
            is JsonValue.Object -> {
                val sortedKeys = value.entries.keys.sorted()
                val children = sortedKeys.map { childKey ->
                    val childPath = objectChildId(path, childKey)
                    buildNode(childKey, childPath, value.entries[childKey]!!)
                }
                val suffix = if (children.size == 1) "key" else "keys"
                JsonTreeNode(
                    id = path,
                    key = key,
                    valueKind = JsonValueKind.OBJECT,
                    summary = "{${children.size} $suffix}",
                    children = children,
                )
            }
            is JsonValue.Array -> {
                val children = value.elements.mapIndexed { idx, element ->
                    buildNode("[$idx]", arrayChildId(path, idx), element)
                }
                val suffix = if (children.size == 1) "item" else "items"
                JsonTreeNode(
                    id = path,
                    key = key,
                    valueKind = JsonValueKind.ARRAY,
                    summary = "[${children.size} $suffix]",
                    children = children,
                )
            }
            is JsonValue.Str -> JsonTreeNode(
                id = path,
                key = key,
                valueKind = JsonValueKind.STRING,
                summary = "\"${value.value}\"",
                rawScalar = value.value,
            )
            is JsonValue.Num -> JsonTreeNode(
                id = path,
                key = key,
                valueKind = JsonValueKind.NUMBER,
                summary = value.raw,
                rawScalar = value.raw,
            )
            is JsonValue.Bool -> {
                val label = if (value.value) "true" else "false"
                JsonTreeNode(
                    id = path,
                    key = key,
                    valueKind = JsonValueKind.BOOL,
                    summary = label,
                    rawScalar = label,
                )
            }
            is JsonValue.Null -> JsonTreeNode(
                id = path,
                key = key,
                valueKind = JsonValueKind.NULL,
                summary = "null",
                rawScalar = "null",
            )
        }
    }
}

class JsonViewerModel {
    var mode: StructuredViewerMode = StructuredViewerMode.TREE
    var isValid: Boolean = true
        private set
    var validationError: String? = null
        private set
    var jsonPathQuery: String = "$"
    var jsonPathResult: String = ""
        private set
    var jsonPathError: String? = null
        private set
    var treeNodes: List<JsonTreeNode> = emptyList()
        private set
    var expandedNodeIds: Set<String> = setOf(JsonTreeBuilder.ROOT_NODE_ID)
        private set

    fun load(text: String) {
        val trimmed = text.trim()
        if (trimmed.isEmpty()) {
            isValid = true
            validationError = null
            treeNodes = emptyList()
            jsonPathResult = ""
            jsonPathError = null
            return
        }
        try {
            treeNodes = JsonTreeBuilder.build(trimmed)
            isValid = true
            validationError = null
            if (expandedNodeIds.isEmpty()) {
                expandedNodeIds = setOf(JsonTreeBuilder.ROOT_NODE_ID)
            }
            evaluateQuery(trimmed)
        } catch (err: Throwable) {
            isValid = false
            validationError = err.message ?: "Invalid JSON"
            treeNodes = emptyList()
            jsonPathResult = ""
        }
    }

    fun formatSource(text: String, pretty: Boolean): String? {
        return try {
            val formatted = formatJson(text, pretty)
            isValid = true
            validationError = null
            formatted
        } catch (err: Throwable) {
            isValid = false
            validationError = err.message ?: "Invalid JSON"
            null
        }
    }

    fun applyPatch(text: String, patchJson: String): String? {
        return try {
            val patched = applyJsonPatchJson(text, patchJson)
            isValid = true
            validationError = null
            patched
        } catch (err: Throwable) {
            validationError = err.message ?: "JSON Patch failed"
            null
        }
    }

    fun evaluateQuery(text: String) {
        val path = jsonPathQuery.trim()
        val trimmed = text.trim()
        if (path.isEmpty() || trimmed.isEmpty()) {
            jsonPathResult = ""
            jsonPathError = null
            return
        }
        try {
            val raw = evaluateJsonpathJson(trimmed, path)
            jsonPathResult = runCatching { formatJson(raw, true) }.getOrDefault(raw)
            jsonPathError = null
        } catch (err: Throwable) {
            jsonPathResult = ""
            jsonPathError = err.message ?: "JSONPath query failed"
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
        val ids = mutableSetOf<String>()
        fun collect(nodes: List<JsonTreeNode>) {
            for (node in nodes) {
                if (node.children.isNotEmpty()) {
                    ids.add(node.id)
                    collect(node.children)
                }
            }
        }
        collect(treeNodes)
        expandedNodeIds = ids
    }

    fun collapseAll() {
        expandedNodeIds = setOf(JsonTreeBuilder.ROOT_NODE_ID)
    }
}
