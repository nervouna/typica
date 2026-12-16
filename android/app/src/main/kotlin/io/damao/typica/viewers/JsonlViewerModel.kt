package io.damao.typica.viewers

import io.damao.typica.data.JsonValue
import io.damao.typica.data.TypicaJsonCodec
import uniffi.typica_ffi.FfiJsonlViewport
import uniffi.typica_ffi.queryJsonlText
import uniffi.typica_ffi.queryJsonlViewportFromFile
import uniffi.typica_ffi.sniffJsonlSchemaFromFile
import java.io.File

enum class JsonlViewerMode(val title: String) {
    TABLE("Table"),
    SOURCE("Source"),
}

enum class JsonlFilterOperator(val raw: String, val symbol: String) {
    EQ("eq", "="),
    NEQ("neq", "!="),
    CONTAINS("contains", "contains"),
    GT("gt", ">"),
    GTE("gte", ">="),
    LT("lt", "<"),
    LTE("lte", "<="),
    EXISTS("exists", "exists"),
}

data class JsonlColumnDescriptor(
    val name: String,
    val fieldType: String,
    val nullable: Boolean,
    val presentCount: ULong,
)

data class JsonlViewportRow(
    val rowIndex: Int,
    val rawJson: String,
    val cells: Map<String, String>,
)

class JsonlViewerModel(
    initialPageSize: ULong = 50uL,
) {
    var mode: JsonlViewerMode = JsonlViewerMode.TABLE
    var pageSize: ULong = initialPageSize.coerceAtLeast(1uL)
    var offset: ULong = 0uL
        private set
    var totalLines: ULong = 0uL
        private set
    var matchedRows: ULong = 0uL
        private set
    var columns: List<JsonlColumnDescriptor> = emptyList()
        private set
    var rows: List<JsonlViewportRow> = emptyList()
        private set
    var errorMessage: String? = null
        private set

    var filterField: String = ""
    var filterOperator: JsonlFilterOperator = JsonlFilterOperator.EQ
    var filterValue: String = ""
    var projectedFields: List<String> = emptyList()

    private var inlineText: String = ""
    private var activeFilePath: String? = null

    val isFileBacked: Boolean
        get() = activeFilePath != null

    val isSourceEditable: Boolean
        get() = !isFileBacked

    val currentPage: Int
        get() = (offset / pageSize.coerceAtLeast(1uL)).toInt() + 1

    val totalPages: Int
        get() = if (matchedRows == 0uL) 1 else ((matchedRows + pageSize - 1uL) / pageSize).toInt()

    val canGoPrevious: Boolean
        get() = offset > 0uL

    val canGoNext: Boolean
        get() = offset + pageSize < matchedRows

    val displayedColumns: List<String>
        get() {
            if (projectedFields.isNotEmpty()) {
                return projectedFields
            }
            if (columns.isNotEmpty()) {
                return columns.map { it.name }
            }
            val ordered = linkedSetOf<String>()
            for (row in rows) {
                for (key in row.cells.keys.sorted()) {
                    ordered.add(key)
                }
            }
            return ordered.toList()
        }

    fun loadInline(text: String) {
        inlineText = text
        activeFilePath = null
        columns = emptyList()
        offset = 0uL
        reloadViewport()
    }

    fun updateInlineText(text: String) {
        inlineText = text
        activeFilePath = null
        columns = emptyList()
        if (offset >= matchedRows && offset > 0uL) {
            offset = 0uL
        }
        reloadViewport()
    }

    fun loadFile(path: String) {
        activeFilePath = path
        inlineText = ""
        offset = 0uL
        try {
            val schema = sniffJsonlSchemaFromFile(path, 200u)
            val needsFlattening = schema.any { it.fieldType == "object" || it.fieldType == "mixed" }
            columns = if (needsFlattening) {
                val sampleLines = readSampleLines(path, 200)
                val sampleRows = sampleLines.mapIndexed { idx, raw ->
                    JsonlViewportRow(idx + 1, raw, decodeCells(raw))
                }
                val knownTypes = schema
                    .filter { it.fieldType != "object" && it.fieldType != "mixed" }
                    .associate { it.path to it.fieldType }
                inferColumns(sampleRows, knownTypes)
            } else {
                schema.map {
                    JsonlColumnDescriptor(
                        name = it.path,
                        fieldType = it.fieldType,
                        nullable = it.nullable,
                        presentCount = it.presentCount,
                    )
                }
            }
            errorMessage = null
        } catch (err: Throwable) {
            columns = emptyList()
            errorMessage = err.message ?: "Failed to inspect JSONL file"
        }
        reloadViewport()
    }

    fun nextPage() {
        if (!canGoNext) return
        offset += pageSize
        reloadViewport()
    }

    fun previousPage() {
        if (!canGoPrevious) return
        offset = if (offset > pageSize) offset - pageSize else 0uL
        reloadViewport()
    }

    fun goToPage(page: Int) {
        val clamped = page.coerceIn(1, totalPages)
        offset = (clamped - 1).toULong() * pageSize
        reloadViewport()
    }

    fun applyFilter(
        field: String,
        op: JsonlFilterOperator,
        value: String,
        projectedFields: List<String> = emptyList(),
    ) {
        filterField = field
        filterOperator = op
        filterValue = value
        this.projectedFields = projectedFields.map { it.trim() }.filter { it.isNotEmpty() }
        offset = 0uL
        reloadViewport()
    }

    fun clearFilter() {
        filterField = ""
        filterOperator = JsonlFilterOperator.EQ
        filterValue = ""
        projectedFields = emptyList()
        offset = 0uL
        reloadViewport()
    }

    fun reloadViewport() {
        val trimmedField = filterField.trim()
        val hasFilter = trimmedField.isNotEmpty()
        val cleanFields = projectedFields.map { it.trim() }.filter { it.isNotEmpty() }

        try {
            val viewport: FfiJsonlViewport
            val path = activeFilePath
            if (path != null) {
                viewport = if (!hasFilter) {
                    queryJsonlViewportFromFile(path, offset, pageSize, cleanFields)
                } else {
                    streamFilterFile(
                        path = path,
                        filterField = trimmedField,
                        filterOp = filterOperator.raw,
                        filterValue = if (filterOperator == JsonlFilterOperator.EXISTS) null else filterValue,
                        fields = cleanFields,
                        offset = offset,
                        limit = pageSize,
                    )
                }
            } else {
                if (inlineText.trim().isEmpty()) {
                    totalLines = 0uL
                    matchedRows = 0uL
                    rows = emptyList()
                    columns = emptyList()
                    errorMessage = null
                    return
                }
                viewport = queryJsonlText(
                    input = inlineText,
                    filterField = if (hasFilter) trimmedField else null,
                    filterOp = if (hasFilter) filterOperator.raw else null,
                    filterValue = if (hasFilter && filterOperator != JsonlFilterOperator.EXISTS) filterValue else null,
                    fields = cleanFields,
                    offset = offset,
                    limit = pageSize,
                )
            }

            totalLines = viewport.totalLines
            matchedRows = viewport.matchedRows
            rows = viewport.rows.mapIndexed { idx, rowJson ->
                val absIdx = offset.toInt() + idx + 1
                JsonlViewportRow(
                    rowIndex = absIdx,
                    rawJson = rowJson,
                    cells = decodeCells(rowJson),
                )
            }

            if (activeFilePath == null && columns.isEmpty()) {
                if (!hasFilter && cleanFields.isEmpty() && offset == 0uL && totalLines <= pageSize) {
                    if (rows.isNotEmpty()) {
                        columns = inferColumns(rows)
                    }
                } else {
                    val sample = runCatching {
                        queryJsonlText(inlineText, null, null, null, emptyList(), 0uL, 200uL)
                    }.getOrNull()
                    val sampleRows = sample?.rows?.mapIndexed { idx, raw ->
                        JsonlViewportRow(idx + 1, raw, decodeCells(raw))
                    }.orEmpty()
                    if (sampleRows.isNotEmpty()) {
                        columns = inferColumns(sampleRows)
                    } else if (rows.isNotEmpty()) {
                        columns = inferColumns(rows)
                    }
                }
            } else if (columns.isEmpty() && rows.isNotEmpty()) {
                columns = inferColumns(rows)
            }
            errorMessage = null
        } catch (err: Throwable) {
            totalLines = 0uL
            matchedRows = 0uL
            rows = emptyList()
            errorMessage = err.message ?: "Failed to query JSONL"
        }
    }

    private fun streamFilterFile(
        path: String,
        filterField: String,
        filterOp: String,
        filterValue: String?,
        fields: List<String>,
        offset: ULong,
        limit: ULong,
    ): FfiJsonlViewport {
        var totalRows = 0uL
        var matchedCount = 0uL
        val collectedRows = mutableListOf<String>()
        val batch = mutableListOf<String>()

        fun flushBatch() {
            if (batch.isEmpty()) return
            val batchText = batch.joinToString("\n")
            batch.clear()
            val result = queryJsonlText(
                input = batchText,
                filterField = filterField,
                filterOp = filterOp,
                filterValue = filterValue,
                fields = fields,
                offset = 0uL,
                limit = maxOf(1, batchText.length).toULong(),
            )
            totalRows += result.totalLines
            for (row in result.rows) {
                if (matchedCount >= offset && collectedRows.size.toULong() < limit) {
                    collectedRows.add(row)
                }
                matchedCount += 1uL
            }
        }

        File(path).bufferedReader().useLines { lines ->
            for (line in lines) {
                if (line.isBlank()) continue
                batch.add(line)
                if (batch.size >= 250) {
                    flushBatch()
                }
            }
        }
        flushBatch()

        return FfiJsonlViewport(
            totalLines = totalRows,
            matchedRows = matchedCount,
            offset = offset,
            limit = limit,
            rows = collectedRows,
        )
    }

    private fun readSampleLines(path: String, maxLines: Int): List<String> {
        val out = mutableListOf<String>()
        File(path).bufferedReader().useLines { lines ->
            for (line in lines) {
                if (line.isBlank()) continue
                out.add(line)
                if (out.size >= maxLines) break
            }
        }
        return out
    }

    companion object {
        fun decodeCells(jsonLine: String): Map<String, String> {
            val entries = TypicaJsonCodec.parseObjectOrNull(jsonLine) ?: return mapOf("value" to jsonLine)
            val out = linkedMapOf<String, String>()
            flattenObject(entries, "", out)
            return out
        }

        private fun flattenObject(entries: Map<String, JsonValue>, prefix: String, out: MutableMap<String, String>) {
            for ((k, v) in entries) {
                val fullKey = if (prefix.isEmpty()) k else "$prefix.$k"
                if (v is JsonValue.Object) {
                    flattenObject(v.entries, fullKey, out)
                } else {
                    out[fullKey] = formatCellValue(v)
                }
            }
        }

        private fun formatCellValue(value: JsonValue): String {
            return when (value) {
                is JsonValue.Null -> "null"
                is JsonValue.Str -> value.value
                is JsonValue.Bool -> if (value.value) "true" else "false"
                is JsonValue.Num -> value.raw
                is JsonValue.Array, is JsonValue.Object -> TypicaJsonCodec.encode(value, pretty = false)
            }
        }

        fun inferColumns(
            rows: List<JsonlViewportRow>,
            knownTypes: Map<String, String> = emptyMap(),
        ): List<JsonlColumnDescriptor> {
            val counts = mutableMapOf<String, ULong>()
            for (row in rows) {
                for (key in row.cells.keys) {
                    counts[key] = (counts[key] ?: 0uL) + 1uL
                }
            }
            val total = rows.size.toULong()
            return counts.keys.sorted().map { key ->
                val count = counts[key] ?: 0uL
                JsonlColumnDescriptor(
                    name = key,
                    fieldType = knownTypes[key] ?: "string",
                    nullable = count < total,
                    presentCount = count,
                )
            }
        }
    }
}
