import Foundation

public enum CommandPaletteFilter {
    public static func filter(
        commands: [WorkspaceCommand],
        query: String
    ) -> [WorkspaceCommand] {
        let trimmed = query.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        if trimmed.isEmpty {
            return commands
        }

        let scored: [(command: WorkspaceCommand, score: Int)] = commands.compactMap { command in
            guard let score = matchScore(command: command, query: trimmed) else {
                return nil
            }
            return (command, score)
        }

        return scored
            .sorted { lhs, rhs in
                if lhs.score != rhs.score {
                    return lhs.score > rhs.score
                }
                if lhs.command.title.count != rhs.command.title.count {
                    return lhs.command.title.count < rhs.command.title.count
                }
                return lhs.command.id < rhs.command.id
            }
            .map(\.command)
    }

    private static func matchScore(command: WorkspaceCommand, query: String) -> Int? {
        let title = command.title.lowercased()
        let id = command.id.lowercased()
        let category = command.category.lowercased()

        if id == query || title == query {
            return 1000
        }
        if title.hasPrefix(query) {
            return 850
        }
        if id.hasPrefix(query) {
            return 800
        }
        if title.contains(query) {
            return 650
        }
        if id.contains(query) {
            return 600
        }
        if category.contains(query) {
            return 450
        }

        let tokens = query.split(whereSeparator: { $0.isWhitespace }).map(String.init)
        if tokens.count > 1 {
            let combined = "\(title) \(id) \(category)"
            if tokens.allSatisfy({ combined.contains($0) }) {
                return 550
            }
        }

        let compactQuery = String(query.filter { !$0.isWhitespace })
        if let subScore = subsequenceScore(needle: compactQuery, haystack: title) {
            return 300 + subScore
        }
        if let subScore = subsequenceScore(needle: compactQuery, haystack: id) {
            return 250 + subScore
        }
        return nil
    }

    private static func subsequenceScore(needle: String, haystack: String) -> Int? {
        if needle.isEmpty {
            return 0
        }
        let needleChars = Array(needle)
        let haystackChars = Array(haystack)
        var needleIndex = 0
        var lastMatchedIndex = -1
        var gapPenalty = 0

        for (index, ch) in haystackChars.enumerated() {
            if ch == needleChars[needleIndex] {
                if lastMatchedIndex >= 0 {
                    gapPenalty += max(0, index - lastMatchedIndex - 1)
                }
                lastMatchedIndex = index
                needleIndex += 1
                if needleIndex == needleChars.count {
                    return max(10, 120 - gapPenalty)
                }
            }
        }
        return nil
    }
}
