import Foundation
import Observation
import TypicaCore
import TypicaFFI

public enum JsonlViewerMode: String, CaseIterable, Hashable, Sendable {
    case table
    case source

    public var displayTitle: String {
        switch self {
        case .table: return "Table"
        case .source: return "Source"
        }
    }
}

public enum JsonlFilterOperator: String, CaseIterable, Hashable, Sendable {
    case eq
    case neq
    case contains
    case gt
    case gte
    case lt
    case lte
    case exists

    public var displayTitle: String {
        switch self {
        case .eq: return "="
        case .neq: return "!="
        case .contains: return "contains"
        case .gt: return ">"
        case .gte: return ">="
        case .lt: return "<"
        case .lte: return "<="
        case .exists: return "exists"
        }
    }
}

public struct JsonlColumnDescriptor: Identifiable, Hashable, Sendable {
    public var id: String { name }
    public let name: String
    public let fieldType: String
    public let nullable: Bool
    public let presentCount: UInt64

    public init(name: String, fieldType: String, nullable: Bool, presentCount: UInt64) {
        self.name = name
        self.fieldType = fieldType
        self.nullable = nullable
        self.presentCount = presentCount
    }
}

public struct JsonlViewportRow: Identifiable, Hashable, Sendable {
    public let id: Int
    public let rowIndex: Int
    public let rawJson: String
    public let cells: [String: String]

    public init(id: Int, rowIndex: Int, rawJson: String, cells: [String: String]) {
        self.id = id
        self.rowIndex = rowIndex
        self.rawJson = rawJson
        self.cells = cells
    }
}

@MainActor
@Observable
public final class JsonlViewerViewModel {
    public var mode: JsonlViewerMode = .table
    public var pageSize: UInt64
    public private(set) var offset: UInt64 = 0
    public private(set) var totalLines: UInt64 = 0
    public private(set) var matchedRows: UInt64 = 0
    public private(set) var columns: [JsonlColumnDescriptor] = []
    public private(set) var rows: [JsonlViewportRow] = []
    public private(set) var errorMessage: String?

    public var filterField: String = ""
    public var filterOperator: JsonlFilterOperator = .eq
    public var filterValue: String = ""
    public var projectedFields: [String] = []

    private var inlineText: String = ""
    private var activeFilePath: String?

    public init(pageSize: UInt64 = 50) {
        self.pageSize = max(1, pageSize)
    }

    public var isFileBacked: Bool {
        activeFilePath != nil
    }

    public var isSourceEditable: Bool {
        !isFileBacked
    }

    public var viewportSourceText: String {
        rows.map(\.rawJson).joined(separator: "\n")
    }

    public var currentPage: Int {
        Int(offset / max(1, pageSize)) + 1
    }

    public var totalPages: Int {
        guard matchedRows > 0 else {
            return 1
        }
        return Int((matchedRows + pageSize - 1) / pageSize)
    }

    public var canGoPrevious: Bool {
        offset > 0
    }

    public var canGoNext: Bool {
        offset + pageSize < matchedRows
    }

    public var displayedColumns: [String] {
        if !projectedFields.isEmpty {
            return projectedFields
        }
        if !columns.isEmpty {
            return columns.map(\.name)
        }
        var seen = Set<String>()
        var ordered: [String] = []
        for row in rows {
            for key in row.cells.keys.sorted() where seen.insert(key).inserted {
                ordered.append(key)
            }
        }
        return ordered
    }

    public func loadInline(_ text: String) {
        inlineText = text
        activeFilePath = nil
        columns = []
        offset = 0
        reloadViewport()
    }

    public func updateInlineText(_ text: String) {
        inlineText = text
        activeFilePath = nil
        columns = []
        if offset >= matchedRows && offset > 0 {
            offset = 0
        }
        reloadViewport()
    }

    public func loadFile(path: String) {
        activeFilePath = path
        inlineText = ""
        offset = 0
        do {
            let schema = try TypicaFormatEngine.sniffJsonlSchemaFromFile(path: path, sampleLimit: 200)
            let needsFlattening = schema.contains { $0.fieldType == "object" || $0.fieldType == "mixed" }
            if needsFlattening {
                let sampledLines = try Self.readSampleNonEmptyLines(fromFileAtPath: path, maxLines: 200)
                let sampleRows = sampledLines.enumerated().map { idx, rawLine in
                    JsonlViewportRow(
                        id: idx + 1,
                        rowIndex: idx + 1,
                        rawJson: rawLine,
                        cells: Self.decodeCells(from: rawLine)
                    )
                }
                let schemaTypes = Dictionary(
                    schema.filter { $0.fieldType != "object" && $0.fieldType != "mixed" }
                        .map { ($0.path, $0.fieldType) },
                    uniquingKeysWith: { first, _ in first }
                )
                columns = Self.inferColumns(from: sampleRows, knownTypes: schemaTypes)
            } else {
                columns = schema.map {
                    JsonlColumnDescriptor(
                        name: $0.path,
                        fieldType: $0.fieldType,
                        nullable: $0.nullable,
                        presentCount: $0.presentCount
                    )
                }
            }
            errorMessage = nil
        } catch {
            columns = []
            errorMessage = error.localizedDescription
        }
        reloadViewport()
    }

    public func nextPage() {
        guard canGoNext else {
            return
        }
        offset += pageSize
        reloadViewport()
    }

    public func previousPage() {
        guard canGoPrevious else {
            return
        }
        offset = offset > pageSize ? offset - pageSize : 0
        reloadViewport()
    }

    public func goToPage(_ page: Int) {
        let clamped = max(1, min(page, totalPages))
        offset = UInt64(clamped - 1) * pageSize
        reloadViewport()
    }

    public func applyFilter(
        field: String,
        op: JsonlFilterOperator,
        value: String,
        projectedFields: [String] = []
    ) {
        filterField = field
        filterOperator = op
        filterValue = value
        self.projectedFields = projectedFields
            .map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }
            .filter { !$0.isEmpty }
        offset = 0
        reloadViewport()
    }

    public func clearFilter() {
        filterField = ""
        filterOperator = .eq
        filterValue = ""
        projectedFields = []
        offset = 0
        reloadViewport()
    }

    public func reloadViewport() {
        let trimmedField = filterField.trimmingCharacters(in: .whitespacesAndNewlines)
        let hasFilter = !trimmedField.isEmpty
        let cleanFields = projectedFields
            .map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }
            .filter { !$0.isEmpty }

        do {
            let viewport: FfiJsonlViewport
            if let filePath = activeFilePath {
                if !hasFilter {
                    viewport = try TypicaFormatEngine.queryJsonlViewportFromFile(
                        path: filePath,
                        offset: offset,
                        limit: pageSize,
                        fields: cleanFields
                    )
                } else {
                    viewport = try streamFilterFile(
                        path: filePath,
                        filterField: trimmedField,
                        filterOp: filterOperator.rawValue,
                        filterValue: filterOperator == .exists ? nil : filterValue,
                        fields: cleanFields,
                        offset: offset,
                        limit: pageSize
                    )
                }
            } else {
                let trimmedInput = inlineText.trimmingCharacters(in: .whitespacesAndNewlines)
                if trimmedInput.isEmpty {
                    totalLines = 0
                    matchedRows = 0
                    rows = []
                    columns = []
                    errorMessage = nil
                    return
                }
                viewport = try TypicaFormatEngine.queryJsonlText(
                    input: inlineText,
                    filterField: hasFilter ? trimmedField : nil,
                    filterOp: hasFilter ? filterOperator.rawValue : nil,
                    filterValue: hasFilter && filterOperator != .exists ? filterValue : nil,
                    fields: cleanFields,
                    offset: offset,
                    limit: pageSize
                )
            }

            totalLines = viewport.totalLines
            matchedRows = viewport.matchedRows
            rows = viewport.rows.enumerated().map { idx, rowJson in
                let absoluteIndex = Int(offset) + idx + 1
                return JsonlViewportRow(
                    id: absoluteIndex,
                    rowIndex: absoluteIndex,
                    rawJson: rowJson,
                    cells: Self.decodeCells(from: rowJson)
                )
            }
            if activeFilePath == nil {
                if columns.isEmpty {
                    if !hasFilter && cleanFields.isEmpty && offset == 0 && totalLines <= pageSize {
                        if !rows.isEmpty {
                            columns = Self.inferColumns(from: rows)
                        }
                    } else if let sampleViewport = try? TypicaFormatEngine.queryJsonlText(
                        input: inlineText,
                        filterField: nil,
                        filterOp: nil,
                        filterValue: nil,
                        fields: [],
                        offset: 0,
                        limit: 200
                    ) {
                        let sampleRows = sampleViewport.rows.enumerated().map { idx, rowJson in
                            JsonlViewportRow(
                                id: idx + 1,
                                rowIndex: idx + 1,
                                rawJson: rowJson,
                                cells: Self.decodeCells(from: rowJson)
                            )
                        }
                        if !sampleRows.isEmpty {
                            columns = Self.inferColumns(from: sampleRows)
                        }
                    } else if !rows.isEmpty {
                        columns = Self.inferColumns(from: rows)
                    }
                }
            } else if columns.isEmpty && !rows.isEmpty {
                columns = Self.inferColumns(from: rows)
            }
            errorMessage = nil
        } catch {
            totalLines = 0
            matchedRows = 0
            rows = []
            errorMessage = error.localizedDescription
        }
    }

    private func streamFilterFile(
        path: String,
        filterField: String,
        filterOp: String,
        filterValue: String?,
        fields: [String],
        offset: UInt64,
        limit: UInt64
    ) throws -> FfiJsonlViewport {
        var totalRows: UInt64 = 0
        var matchedCount: UInt64 = 0
        var collectedRows: [String] = []
        var batchLines: [String] = []

        func flushBatch() throws {
            guard !batchLines.isEmpty else {
                return
            }
            let batchText = batchLines.joined(separator: "\n")
            batchLines.removeAll(keepingCapacity: true)
            let batchResult = try TypicaFormatEngine.queryJsonlText(
                input: batchText,
                filterField: filterField,
                filterOp: filterOp,
                filterValue: filterValue,
                fields: fields,
                offset: 0,
                limit: UInt64(max(1, batchText.count))
            )
            totalRows += batchResult.totalLines
            for row in batchResult.rows {
                if matchedCount >= offset && UInt64(collectedRows.count) < limit {
                    collectedRows.append(row)
                }
                matchedCount += 1
            }
        }

        try Self.streamNonEmptyLines(fromFileAtPath: path) { line in
            batchLines.append(line)
            if batchLines.count >= 250 {
                try flushBatch()
            }
        }
        try flushBatch()

        return FfiJsonlViewport(
            totalLines: totalRows,
            matchedRows: matchedCount,
            offset: offset,
            limit: limit,
            rows: collectedRows
        )
    }

    private static func streamNonEmptyLines(
        fromFileAtPath path: String,
        maxLines: Int? = nil,
        handleLine: (String) throws -> Void
    ) throws {
        guard let handle = FileHandle(forReadingAtPath: path) else {
            throw TypicaFormatError.storage("Unable to open JSONL file")
        }
        defer { try? handle.close() }

        var buffer = Data()
        let chunkSize = 64 * 1024
        var emitted = 0

        while true {
            let chunk = try handle.read(upToCount: chunkSize) ?? Data()
            if chunk.isEmpty {
                break
            }
            buffer.append(chunk)
            while let newlineRange = buffer.firstRange(of: Data([0x0A])) {
                let lineData = buffer.subdata(in: buffer.startIndex..<newlineRange.lowerBound)
                buffer.removeSubrange(buffer.startIndex...newlineRange.lowerBound)
                if let line = String(data: lineData, encoding: .utf8),
                   !line.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                    try handleLine(line)
                    emitted += 1
                    if let maxLines, emitted >= maxLines {
                        return
                    }
                }
            }
        }

        if !buffer.isEmpty,
           let tail = String(data: buffer, encoding: .utf8),
           !tail.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            try handleLine(tail)
        }
    }

    private static func readSampleNonEmptyLines(fromFileAtPath path: String, maxLines: Int) throws -> [String] {
        var lines: [String] = []
        lines.reserveCapacity(min(maxLines, 200))
        try streamNonEmptyLines(fromFileAtPath: path, maxLines: maxLines) { line in
            lines.append(line)
        }
        return lines
    }

    private static func decodeCells(from jsonString: String) -> [String: String] {
        guard let data = jsonString.data(using: .utf8),
              let obj = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else {
            return ["value": jsonString]
        }
        var out: [String: String] = [:]
        flattenObject(obj, prefix: "", into: &out)
        return out
    }

    private static func flattenObject(_ obj: [String: Any], prefix: String, into out: inout [String: String]) {
        for (key, value) in obj {
            let fullKey = prefix.isEmpty ? key : "\(prefix).\(key)"
            if let nested = value as? [String: Any] {
                flattenObject(nested, prefix: fullKey, into: &out)
            } else {
                out[fullKey] = formatCellValue(value)
            }
        }
    }

    private static func formatCellValue(_ value: Any) -> String {
        if value is NSNull {
            return "null"
        }
        if let str = value as? String {
            return str
        }
        if let num = value as? NSNumber {
            if CFGetTypeID(num) == CFBooleanGetTypeID() {
                return num.boolValue ? "true" : "false"
            }
            return num.stringValue
        }
        if let data = try? JSONSerialization.data(withJSONObject: value, options: []),
           let compact = String(data: data, encoding: .utf8) {
            return compact
        }
        return String(describing: value)
    }

    private static func inferColumns(
        from rows: [JsonlViewportRow],
        knownTypes: [String: String] = [:]
    ) -> [JsonlColumnDescriptor] {
        var counts: [String: UInt64] = [:]
        for row in rows {
            for key in row.cells.keys {
                counts[key, default: 0] += 1
            }
        }
        return counts.keys.sorted().map { key in
            JsonlColumnDescriptor(
                name: key,
                fieldType: knownTypes[key] ?? "string",
                nullable: (counts[key] ?? 0) < UInt64(rows.count),
                presentCount: counts[key] ?? 0
            )
        }
    }
}
