import SwiftUI
import TypicaCore

public struct CommandPaletteView: View {
    @Bindable var layout: WorkspaceLayoutState
    let commands: [WorkspaceCommand]
    let theme: WorkspaceTheme
    let onSelectCommand: (String) -> Void
    @FocusState private var isQueryFocused: Bool

    public init(
        layout: WorkspaceLayoutState,
        commands: [WorkspaceCommand],
        theme: WorkspaceTheme,
        onSelectCommand: @escaping (String) -> Void
    ) {
        self.layout = layout
        self.commands = commands
        self.theme = theme
        self.onSelectCommand = onSelectCommand
    }

    private var filteredCommands: [WorkspaceCommand] {
        CommandPaletteFilter.filter(commands: commands, query: layout.commandPaletteQuery)
    }

    public var body: some View {
        VStack(spacing: 0) {
            HStack(spacing: 10) {
                Image(systemName: "magnifyingglass")
                    .foregroundStyle(Color(typicaHex: theme.tokens.fgMuted))
                TextField("Type a command...", text: $layout.commandPaletteQuery)
                    .textFieldStyle(.plain)
                    .focused($isQueryFocused)
                    .onSubmit {
                        if let first = filteredCommands.first {
                            onSelectCommand(first.id)
                        }
                    }
                Button("Esc") {
                    layout.closeCommandPalette()
                }
                .buttonStyle(.bordered)
                .keyboardShortcut(.escape, modifiers: [])
            }
            .padding(14)
            .background(Color(typicaHex: theme.tokens.bgElevated))

            Divider()

            List(filteredCommands) { command in
                Button {
                    onSelectCommand(command.id)
                } label: {
                    HStack {
                        VStack(alignment: .leading, spacing: 2) {
                            Text(command.title)
                                .font(.body)
                                .foregroundStyle(Color(typicaHex: theme.tokens.fgPrimary))
                            Text(command.id)
                                .font(.caption.monospaced())
                                .foregroundStyle(Color(typicaHex: theme.tokens.fgMuted))
                        }
                        Spacer()
                        Text(command.category.uppercased())
                            .font(.caption2.weight(.semibold))
                            .padding(.horizontal, 6)
                            .padding(.vertical, 3)
                            .background(Color(typicaHex: theme.tokens.bgSecondary))
                            .foregroundStyle(Color(typicaHex: theme.tokens.fgSecondary))
                            .clipShape(RoundedRectangle(cornerRadius: 4))
                    }
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
            }
            .listStyle(.plain)
        }
        .frame(minWidth: 300, idealWidth: 520, minHeight: 320, idealHeight: 420)
        .background(Color(typicaHex: theme.tokens.bgPrimary))
        .onAppear {
            isQueryFocused = true
        }
    }
}
