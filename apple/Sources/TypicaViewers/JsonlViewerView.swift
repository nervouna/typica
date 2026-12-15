import SwiftUI
import TypicaCore

public struct JsonlViewerView: View {
    let item: WorkspaceItem
    @Binding var sourceText: String
    let bridge: TypicaWorkspaceBridge?
    let theme: WorkspaceTheme
    @State private var viewModel = JsonlViewerViewModel()
    @State private var filterFieldInput: String = ""
    @State private var filterOpInput: JsonlFilterOperator = .eq
    @State private var filterValueInput: String = ""
    @State private var projectionInput: String = ""

    public init(
        item: WorkspaceItem,
        sourceText: Binding<String>,
        bridge: TypicaWorkspaceBridge?,
        theme: WorkspaceTheme
    ) {
        self.item = item
        self._sourceText = sourceText
        self.bridge = bridge
        self.theme = theme
    }

    public var body: some View {
        VStack(spacing: 0) {
            toolbarBar
            Divider()
            filterBar
            Divider()
            contentBody
            Divider()
            paginationFooter
        }
        .background(Color(viewerHex: theme.tokens.bgPrimary))
        .onAppear {
            loadInitialSource()
        }
        .onChange(of: item.id) { _, _ in
            loadInitialSource()
        }
        .onChange(of: item.blobSha256) { _, _ in
            loadInitialSource()
        }
        .onChange(of: sourceText) { _, newValue in
            if viewModel.isSourceEditable {
                viewModel.updateInlineText(newValue)
            }
        }
    }

    private var toolbarBar: some View {
        HStack(spacing: 10) {
            Picker("Mode", selection: $viewModel.mode) {
                ForEach(JsonlViewerMode.allCases, id: \.self) { mode in
                    Text(mode.displayTitle).tag(mode)
                }
            }
            .pickerStyle(.segmented)
            .frame(maxWidth: 180)

            Text("\(viewModel.matchedRows) matched / \(viewModel.totalLines) rows")
                .font(.caption.monospaced())
                .foregroundStyle(Color(viewerHex: theme.tokens.fgMuted))

            if viewModel.isFileBacked {
                Text("Cached Blob (Read-Only)")
                    .font(.caption)
                    .padding(.horizontal, 6)
                    .padding(.vertical, 2)
                    .background(Color(viewerHex: theme.tokens.bgElevated))
                    .clipShape(Capsule())
            }

            Spacer()

            if !viewModel.columns.isEmpty {
                Text("\(viewModel.columns.count) columns")
                    .font(.caption)
                    .foregroundStyle(Color(viewerHex: theme.tokens.fgSecondary))
            }
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 8)
        .background(Color(viewerHex: theme.tokens.bgSecondary))
    }

    private var filterBar: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 8) {
                TextField("Field (e.g. user.role)", text: $filterFieldInput)
                    .textFieldStyle(.roundedBorder)
                    .font(.caption.monospaced())

                Picker("Op", selection: $filterOpInput) {
                    ForEach(JsonlFilterOperator.allCases, id: \.self) { op in
                        Text(op.displayTitle).tag(op)
                    }
                }
                .frame(maxWidth: 110)

                if filterOpInput != .exists {
                    TextField("Value", text: $filterValueInput)
                        .textFieldStyle(.roundedBorder)
                        .font(.caption.monospaced())
                }

                TextField("Columns (a,b)", text: $projectionInput)
                    .textFieldStyle(.roundedBorder)
                    .font(.caption.monospaced())

                Button("Apply") {
                    let fields = projectionInput
                        .split(separator: ",")
                        .map { String($0) }
                    viewModel.applyFilter(
                        field: filterFieldInput,
                        op: filterOpInput,
                        value: filterValueInput,
                        projectedFields: fields
                    )
                }
                .buttonStyle(.borderedProminent)

                Button("Reset") {
                    filterFieldInput = ""
                    filterOpInput = .eq
                    filterValueInput = ""
                    projectionInput = ""
                    viewModel.clearFilter()
                }
                .buttonStyle(.bordered)
            }

            if let errorMessage = viewModel.errorMessage {
                Text(errorMessage)
                    .font(.caption.monospaced())
                    .foregroundStyle(Color(viewerHex: theme.tokens.error))
            }
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 8)
        .background(Color(viewerHex: theme.tokens.bgElevated))
    }

    @ViewBuilder
    private var contentBody: some View {
        switch viewModel.mode {
        case .table:
            tablePane
        case .source:
            if viewModel.isSourceEditable {
                TextEditor(text: $sourceText)
                    .font(.system(size: CGFloat(theme.typography.fontSize), design: .monospaced))
                    .scrollContentBackground(.hidden)
                    .background(Color(viewerHex: theme.tokens.bgPrimary))
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            } else {
                readOnlyBlobSourcePane
            }
        }
    }

    private var readOnlyBlobSourcePane: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 8) {
                Image(systemName: "lock.doc")
                    .foregroundStyle(Color(viewerHex: theme.tokens.fgMuted))
                Text("Read-only cached blob source (page \(viewModel.currentPage) of \(viewModel.totalPages)).")
                    .font(.caption)
                    .foregroundStyle(Color(viewerHex: theme.tokens.fgSecondary))
                Spacer()
            }
            .padding(.horizontal, 12)
            .padding(.vertical, 8)
            .background(Color(viewerHex: theme.tokens.bgSecondary))

            Divider()

            if viewModel.rows.isEmpty {
                ContentUnavailableView(
                    "No Rows",
                    systemImage: "doc.text",
                    description: Text(viewModel.errorMessage ?? "No matching JSONL records in this viewport.")
                )
            } else {
                ScrollView([.horizontal, .vertical]) {
                    Text(viewModel.viewportSourceText)
                        .font(.system(size: CGFloat(theme.typography.fontSize), design: .monospaced))
                        .foregroundStyle(Color(viewerHex: theme.tokens.fgPrimary))
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .padding(12)
                        .textSelection(.enabled)
                }
                .background(Color(viewerHex: theme.tokens.bgPrimary))
                .frame(maxWidth: .infinity, maxHeight: .infinity)
            }
        }
    }

    private var tablePane: some View {
        let headers = viewModel.displayedColumns
        return Group {
            if viewModel.rows.isEmpty {
                ContentUnavailableView(
                    "No Rows",
                    systemImage: "tablecells",
                    description: Text(viewModel.errorMessage ?? "No matching JSONL records in this viewport.")
                )
            } else {
                ScrollView([.horizontal, .vertical]) {
                    LazyVStack(alignment: .leading, spacing: 0, pinnedViews: [.sectionHeaders]) {
                        Section {
                            ForEach(viewModel.rows) { row in
                                HStack(spacing: 0) {
                                    Text("\(row.rowIndex)")
                                        .font(.caption.monospaced())
                                        .foregroundStyle(Color(viewerHex: theme.tokens.fgMuted))
                                        .frame(width: 56, alignment: .trailing)
                                        .padding(.horizontal, 8)
                                        .padding(.vertical, 6)

                                    ForEach(headers, id: \.self) { column in
                                        Text(row.cells[column] ?? "")
                                            .font(.caption.monospaced())
                                            .foregroundStyle(Color(viewerHex: theme.tokens.fgPrimary))
                                            .frame(width: 160, alignment: .leading)
                                            .padding(.horizontal, 8)
                                            .padding(.vertical, 6)
                                            .lineLimit(2)
                                    }
                                }
                                .background(
                                    row.rowIndex.isMultiple(of: 2)
                                        ? Color(viewerHex: theme.tokens.bgSecondary).opacity(0.45)
                                        : Color.clear
                                )
                                Divider()
                            }
                        } header: {
                            HStack(spacing: 0) {
                                Text("#")
                                    .font(.caption.monospaced().weight(.semibold))
                                    .frame(width: 56, alignment: .trailing)
                                    .padding(.horizontal, 8)
                                    .padding(.vertical, 8)
                                ForEach(headers, id: \.self) { column in
                                    Text(column)
                                        .font(.caption.monospaced().weight(.semibold))
                                        .frame(width: 160, alignment: .leading)
                                        .padding(.horizontal, 8)
                                        .padding(.vertical, 8)
                                }
                            }
                            .foregroundStyle(Color(viewerHex: theme.tokens.fgSecondary))
                            .background(Color(viewerHex: theme.tokens.bgElevated))
                        }
                    }
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
            }
        }
    }

    private var paginationFooter: some View {
        HStack(spacing: 12) {
            Button("Previous") {
                viewModel.previousPage()
            }
            .disabled(!viewModel.canGoPrevious)
            .buttonStyle(.bordered)

            Text("Page \(viewModel.currentPage) of \(viewModel.totalPages)")
                .font(.caption.monospaced())
                .foregroundStyle(Color(viewerHex: theme.tokens.fgSecondary))

            Button("Next") {
                viewModel.nextPage()
            }
            .disabled(!viewModel.canGoNext)
            .buttonStyle(.bordered)

            Spacer()

            Text("Viewport limit: \(viewModel.pageSize)")
                .font(.caption)
                .foregroundStyle(Color(viewerHex: theme.tokens.fgMuted))
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 8)
        .background(Color(viewerHex: theme.tokens.bgSecondary))
    }

    private func loadInitialSource() {
        if let sha256 = item.blobSha256,
           let bridge,
           let blobData = try? bridge.getCachedBlob(sha256: sha256),
           let url = BlobTempFileStore.writeCachedFile(
               data: blobData,
               itemId: item.id,
               preferredExtension: "jsonl"
           ) {
            viewModel.loadFile(path: url.path)
            return
        }
        viewModel.loadInline(sourceText)
    }
}
