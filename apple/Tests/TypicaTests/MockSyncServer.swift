import CryptoKit
import Foundation
import Network

final class MockSyncHttpAndWsServer: @unchecked Sendable {
    private struct State {
        var seq: UInt64 = 0
        var items: [String: [String: Any]] = [:]
        var syncLog: [[String: Any]] = []
        var blobs: [String: (data: Data, mimeType: String)] = [:]
        var stagedBlobs: [String: (data: Data, mimeType: String)] = [:]
        var thumbnails: [String: (data: Data, mimeType: String, etag: String)] = [:]
        var requests: [(method: String, path: String)] = []
        var wsConnections: [NWConnection] = []
        var pendingWsMessages: [String] = []
        var remoteGraphResponse: [String: Any]?
        var remoteSearchResults: [[String: Any]] = []
        var remoteSearchModeUsedOverride: String?
        var remoteSearchDegraded: Bool = false
        var searchRequests: [(mode: String, query: String, folderId: String?)] = []
        var aiStatuses: [String: [String: Any]] = [:]
        var aiRequests: [(method: String, itemId: String)] = []
        var configs: [String: [String: Any]] = [:]
        var configRequests: [(method: String, key: String)] = []
        var vaultParams: [String: Any]?
        var lastVaultSetupBody: [String: Any]?
        var passkeys: [[String: Any]] = []
        var ownerPassword: String = "initial-password"
        var isOwnerSessionToken: Bool = true
        var activeOtherSessions: Int = 0
        var passwordRateLimitRetryAfterSeconds: Int?
        var revisions: [String: [[String: Any]]] = [:]
        var queuedPushResponses: [(status: Int, body: [String: Any])] = []
        var requestGate: RequestGate?
    }

    private final class RequestGate: @unchecked Sendable {
        let method: String
        let path: String
        var triggered = false
        let entered = DispatchSemaphore(value: 0)
        let release = DispatchSemaphore(value: 0)

        init(method: String, path: String) {
            self.method = method
            self.path = path
        }
    }

    private let expectedToken: String
    private let queue = DispatchQueue(label: "typica.mock.sync.server")
    private let lock = NSLock()
    private var state = State()
    private var listener: NWListener?
    private var activeConnections: [ObjectIdentifier: NWConnection] = [:]
    public private(set) var port: UInt16 = 0

    var baseURL: String {
        "http://127.0.0.1:\(port)"
    }

    init(expectedToken: String = "pat_test") throws {
        self.expectedToken = expectedToken
        let params = NWParameters.tcp
        params.allowLocalEndpointReuse = true
        let listener = try NWListener(using: params, on: .any)
        self.listener = listener

        let readySemaphore = DispatchSemaphore(value: 0)
        final class StartupBox: @unchecked Sendable {
            var error: Error?
            var port: UInt16 = 0
        }
        let startup = StartupBox()

        listener.stateUpdateHandler = { [weak listener] newState in
            switch newState {
            case .ready:
                startup.port = listener?.port?.rawValue ?? 0
                readySemaphore.signal()
            case .failed(let err):
                startup.error = err
                readySemaphore.signal()
            case .cancelled:
                readySemaphore.signal()
            default:
                break
            }
        }

        listener.newConnectionHandler = { [weak self] conn in
            self?.acceptConnection(conn)
        }

        listener.start(queue: queue)
        readySemaphore.wait()
        if let err = startup.error {
            listener.cancel()
            throw err
        }
        self.port = startup.port
    }

    deinit {
        stop()
    }

    func stop() {
        let connectionsToCancel: [NWConnection]
        let currentListener: NWListener?
        let pendingGate: RequestGate?
        lock.lock()
        connectionsToCancel = Array(activeConnections.values)
        activeConnections.removeAll()
        state.wsConnections.removeAll()
        currentListener = listener
        listener = nil
        pendingGate = state.requestGate
        state.requestGate = nil
        lock.unlock()

        pendingGate?.entered.signal()
        pendingGate?.release.signal()
        currentListener?.cancel()
        for conn in connectionsToCancel {
            conn.cancel()
        }
    }

    func putThumbnail(sha256: String, bytes: Data, mimeType: String = "image/webp") {
        let digest = SHA256.hash(data: bytes).map { String(format: "%02x", $0) }.joined()
        lock.withLock {
            state.thumbnails[sha256] = (bytes, mimeType, "\"thumb-\(digest)\"")
        }
    }

    func putBlob(sha256: String, bytes: Data, mimeType: String = "application/octet-stream") {
        lock.withLock {
            state.blobs[sha256] = (bytes, mimeType)
        }
    }

    func seedItem(
        id: String,
        kind: String = "markdown",
        mimeType: String = "text/markdown",
        title: String,
        contentInline: String?,
        blobSha256: String? = nil,
        revision: Int = 1
    ) -> UInt64 {
        let seq: UInt64 = lock.withLock {
            state.seq += 1
            let nextSeq = state.seq
            let itemObj: [String: Any] = [
                "id": id,
                "kind": kind,
                "mime_type": mimeType,
                "title": title,
                "content_inline": contentInline as Any,
                "blob_sha256": blobSha256 ?? NSNull(),
                "folder_id": NSNull(),
                "encryption_mode": "none",
                "encryption_meta": NSNull(),
                "ai_index_status": "pending",
                "byte_size": (contentInline?.utf8.count ?? 0),
                "metadata": [String: Any](),
                "pinned": false,
                "revision": revision,
                "created_at": 1_000,
                "updated_at": 1_000,
                "deleted_at": NSNull(),
                "tags": [Any](),
                "backlinks": [Any](),
                "outgoing_links": [Any](),
            ]
            state.items[id] = itemObj
            state.syncLog.append([
                "seq": nextSeq,
                "entity_type": "item",
                "entity_id": id,
                "op": "upsert",
                "payload": NSNull(),
                "created_at": 1_000,
            ])
            return nextSeq
        }
        return seq
    }

    func broadcastWsItemUpsert(seq: UInt64, itemId: String) {
        let payload: [String: Any] = [
            "seq": seq,
            "entity_type": "item",
            "entity_id": itemId,
            "op": "upsert",
        ]
        guard let data = try? JSONSerialization.data(withJSONObject: payload),
              let text = String(data: data, encoding: .utf8) else {
            return
        }
        let targets: [NWConnection] = lock.withLock {
            if state.wsConnections.isEmpty {
                state.pendingWsMessages.append(text)
                return []
            }
            return state.wsConnections
        }
        for conn in targets {
            sendWebSocketTextFrame(text, on: conn)
        }
    }

    func broadcastWsConfigUpsert(seq: UInt64, key: String) {
        let payload: [String: Any] = [
            "seq": seq,
            "entity_type": "config",
            "entity_id": key,
            "op": "upsert",
        ]
        guard let data = try? JSONSerialization.data(withJSONObject: payload),
              let text = String(data: data, encoding: .utf8) else {
            return
        }
        let targets: [NWConnection] = lock.withLock {
            if state.wsConnections.isEmpty {
                state.pendingWsMessages.append(text)
                return []
            }
            return state.wsConnections
        }
        for conn in targets {
            sendWebSocketTextFrame(text, on: conn)
        }
    }

    func requestCount(method: String, path: String) -> Int {
        lock.withLock {
            state.requests.filter { $0.method == method && $0.path == path }.count
        }
    }

    func wsConnectionCount() -> Int {
        lock.withLock { state.wsConnections.count }
    }

    func storedBlob(sha256: String) -> Data? {
        lock.withLock { state.blobs[sha256]?.data }
    }

    func storedThumbnail(sha256: String) -> Data? {
        lock.withLock { state.thumbnails[sha256]?.data }
    }

    func setRemoteGraph(nodes: [[String: Any]], edges: [[String: Any]]) {
        lock.withLock {
            state.remoteGraphResponse = [
                "nodes": nodes,
                "edges": edges,
            ]
        }
    }

    func setRemoteSearchResponse(
        results: [[String: Any]],
        modeUsedOverride: String? = nil,
        degraded: Bool = false
    ) {
        lock.withLock {
            state.remoteSearchResults = results
            state.remoteSearchModeUsedOverride = modeUsedOverride
            state.remoteSearchDegraded = degraded
        }
    }

    func setAiStatus(
        itemId: String,
        status: String,
        aiEnabled: Bool = true,
        policyReason: String? = nil,
        revision: UInt64 = 1,
        updatedAt: Int64 = 1_000
    ) {
        lock.withLock {
            state.aiStatuses[itemId] = [
                "item_id": itemId,
                "ai_index_status": status,
                "ai_enabled": aiEnabled,
                "policy_reason": policyReason ?? NSNull(),
                "revision": revision,
                "updated_at": updatedAt,
            ]
        }
    }

    func recordedSearchRequests() -> [(mode: String, query: String, folderId: String?)] {
        lock.withLock { state.searchRequests }
    }

    func recordedAiRequests() -> [(method: String, itemId: String)] {
        lock.withLock { state.aiRequests }
    }

    @discardableResult
    func setConfig(key: String, value: Any, revision: UInt64 = 1, updatedAt: Int64 = 1_000) -> UInt64 {
        lock.withLock {
            state.seq += 1
            let nextSeq = state.seq
            state.configs[key] = [
                "key": key,
                "value": value,
                "revision": revision,
                "updated_at": updatedAt,
            ]
            state.syncLog.append([
                "seq": nextSeq,
                "entity_type": "config",
                "entity_id": key,
                "op": "upsert",
                "payload": ["revision": revision],
                "created_at": updatedAt,
            ])
            return nextSeq
        }
    }

    func clearConfig(key: String) {
        lock.withLock {
            _ = state.configs.removeValue(forKey: key)
        }
    }

    func getConfigEntry(key: String) -> [String: Any]? {
        lock.withLock { state.configs[key] }
    }

    func recordedConfigRequests() -> [(method: String, key: String)] {
        lock.withLock { state.configRequests }
    }

    func recordedRequests() -> [(method: String, path: String)] {
        lock.withLock { state.requests }
    }

    func setVaultParams(
        configured: Bool,
        vaultKdfSalt: String?,
        vaultKeyCheck: String?,
        updatedAt: Int64 = 1_000
    ) {
        lock.withLock {
            if configured {
                state.vaultParams = [
                    "configured": true,
                    "vault_kdf_salt": vaultKdfSalt as Any,
                    "vault_key_check": vaultKeyCheck as Any,
                    "updated_at": updatedAt,
                ]
            } else {
                state.vaultParams = nil
            }
        }
    }

    func currentVaultParams() -> [String: Any]? {
        lock.withLock { state.vaultParams }
    }

    func lastVaultSetupBody() -> [String: Any]? {
        lock.withLock { state.lastVaultSetupBody }
    }

    func setPasskeys(_ passkeys: [[String: Any]]) {
        lock.withLock {
            state.passkeys = passkeys
        }
    }

    func currentPasskeys() -> [[String: Any]] {
        lock.withLock { state.passkeys }
    }

    func setOwnerPassword(_ password: String) {
        lock.withLock {
            state.ownerPassword = password
        }
    }

    func currentOwnerPassword() -> String {
        lock.withLock { state.ownerPassword }
    }

    func setOwnerSessionToken(_ isSession: Bool) {
        lock.withLock {
            state.isOwnerSessionToken = isSession
        }
    }

    func setActiveOtherSessions(_ count: Int) {
        lock.withLock {
            state.activeOtherSessions = max(0, count)
        }
    }

    func currentActiveOtherSessions() -> Int {
        lock.withLock { state.activeOtherSessions }
    }

    func setPasswordRateLimit(retryAfterSeconds: Int?) {
        lock.withLock {
            state.passwordRateLimitRetryAfterSeconds = retryAfterSeconds
        }
    }

    func enqueuePushResponse(status: Int, body: [String: Any]) {
        lock.withLock {
            state.queuedPushResponses.append((status: status, body: body))
        }
    }

    func setRequestGate(method: String, path: String) {
        let previousGate: RequestGate? = lock.withLock {
            let old = state.requestGate
            state.requestGate = RequestGate(method: method, path: path)
            return old
        }
        previousGate?.entered.signal()
        previousGate?.release.signal()
    }

    func waitForRequestGate(timeoutSeconds: TimeInterval = 5) async throws {
        let gate = lock.withLock { state.requestGate }
        guard let gate else {
            return
        }
        try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<Void, Error>) in
            DispatchQueue.global().async {
                let result = gate.entered.wait(timeout: .now() + timeoutSeconds)
                switch result {
                case .success:
                    continuation.resume(returning: ())
                case .timedOut:
                    continuation.resume(throwing: URLError(.timedOut))
                }
            }
        }
    }

    func releaseRequestGate() {
        let gate: RequestGate? = lock.withLock {
            let current = state.requestGate
            state.requestGate = nil
            return current
        }
        gate?.release.signal()
    }

    func itemRecord(id: String) -> [String: Any]? {
        lock.withLock { state.items[id] }
    }

    func itemRevisions(itemId: String) -> [[String: Any]] {
        lock.withLock { state.revisions[itemId] ?? [] }
    }

    private func acceptConnection(_ conn: NWConnection) {
        let id = ObjectIdentifier(conn)
        lock.withLock {
            activeConnections[id] = conn
        }
        conn.stateUpdateHandler = { [weak self] connState in
            if case .failed = connState {
                self?.removeConnection(conn)
            } else if case .cancelled = connState {
                self?.removeConnection(conn)
            }
        }
        conn.start(queue: queue)
        readLoop(conn: conn, buffer: Data())
    }

    private func removeConnection(_ conn: NWConnection) {
        let id = ObjectIdentifier(conn)
        lock.withLock {
            activeConnections.removeValue(forKey: id)
            state.wsConnections.removeAll { ObjectIdentifier($0) == id }
        }
    }

    private func readLoop(conn: NWConnection, buffer: Data) {
        var working = buffer
        while true {
            guard let headerEnd = working.range(of: Data("\r\n\r\n".utf8)) else {
                break
            }
            let headerData = working[..<headerEnd.lowerBound]
            guard let headerText = String(data: headerData, encoding: .utf8) else {
                conn.cancel()
                return
            }
            let lines = headerText.components(separatedBy: "\r\n")
            guard let requestLine = lines.first else {
                conn.cancel()
                return
            }
            let parts = requestLine.split(separator: " ", omittingEmptySubsequences: true)
            guard parts.count >= 2 else {
                conn.cancel()
                return
            }
            let method = String(parts[0])
            let target = String(parts[1])
            var headers: [String: String] = [:]
            for line in lines.dropFirst() {
                if let colon = line.firstIndex(of: ":") {
                    let key = String(line[..<colon]).trimmingCharacters(in: .whitespaces).lowercased()
                    let val = String(line[line.index(after: colon)...]).trimmingCharacters(in: .whitespaces)
                    headers[key] = val
                }
            }
            let contentLength = Int(headers["content-length"] ?? "0") ?? 0
            let bodyStart = headerEnd.upperBound
            let totalNeeded = bodyStart + contentLength
            if working.count < totalNeeded {
                break
            }
            let body = Data(working[bodyStart..<totalNeeded])
            working = Data(working[totalNeeded...])

            if headers["upgrade"]?.lowercased() == "websocket" {
                handleWebSocketUpgrade(conn: conn, target: target, headers: headers)
                return
            }

            let responseData = handleHttpRequest(method: method, target: target, headers: headers, body: body)
            conn.send(content: responseData, completion: .contentProcessed { _ in })
            if headers["connection"]?.lowercased() == "close" {
                conn.cancel()
                return
            }
        }

        let remainingBuffer = working
        conn.receive(minimumIncompleteLength: 1, maximumLength: 65536) { [weak self] data, _, isComplete, error in
            guard let self else {
                return
            }
            if let data, !data.isEmpty {
                var next = remainingBuffer
                next.append(data)
                self.readLoop(conn: conn, buffer: next)
                return
            }
            if isComplete || error != nil {
                conn.cancel()
                self.removeConnection(conn)
            }
        }
    }

    private func handleWebSocketUpgrade(conn: NWConnection, target: String, headers: [String: String]) {
        guard headers["authorization"] == "Bearer \(expectedToken)",
              let wsKey = headers["sec-websocket-key"] else {
            let unauth = httpResponse(status: 401, contentType: "application/json", body: Data("{\"error\":\"Unauthorized\"}".utf8), extraHeaders: ["Connection": "close"])
            conn.send(content: unauth, completion: .contentProcessed { _ in
                conn.cancel()
            })
            return
        }

        let targetComponents = URLComponents(string: "http://localhost\(target)")
        let path = targetComponents?.path ?? target
        lock.withLock {
            state.requests.append(("WS", path))
        }

        let magic = wsKey + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
        let acceptDigest = Insecure.SHA1.hash(data: Data(magic.utf8))
        let accept = Data(acceptDigest).base64EncodedString()
        let handshake = "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: \(accept)\r\n\r\n"

        conn.send(content: Data(handshake.utf8), completion: .contentProcessed { [weak self] error in
            guard error == nil, let self else {
                return
            }
            let pendingToSend: [String] = self.lock.withLock {
                self.state.wsConnections.append(conn)
                let queued = self.state.pendingWsMessages
                self.state.pendingWsMessages.removeAll()
                return queued
            }
            for msg in pendingToSend {
                self.sendWebSocketTextFrame(msg, on: conn)
            }
        })
        readWebSocketFrames(conn: conn, buffer: Data())
    }

    private func readWebSocketFrames(conn: NWConnection, buffer: Data) {
        var working = buffer
        while working.count >= 2 {
            let b0 = working[working.startIndex]
            let b1 = working[working.startIndex + 1]
            let opcode = b0 & 0x0F
            let masked = (b1 & 0x80) != 0
            var length = Int(b1 & 0x7F)
            var offset = 2
            if length == 126 {
                guard working.count >= 4 else { break }
                length = (Int(working[working.startIndex + 2]) << 8) | Int(working[working.startIndex + 3])
                offset = 4
            } else if length == 127 {
                guard working.count >= 10 else { break }
                var acc: UInt64 = 0
                for idx in 0..<8 {
                    acc = (acc << 8) | UInt64(working[working.startIndex + 2 + idx])
                }
                length = Int(acc)
                offset = 10
            }
            let maskLen = masked ? 4 : 0
            guard working.count >= offset + maskLen + length else {
                break
            }
            var payload = Data(working[(working.startIndex + offset + maskLen)..<(working.startIndex + offset + maskLen + length)])
            if masked {
                let maskStart = working.startIndex + offset
                let mask = [working[maskStart], working[maskStart + 1], working[maskStart + 2], working[maskStart + 3]]
                for idx in 0..<payload.count {
                    payload[payload.startIndex + idx] ^= mask[idx % 4]
                }
            }
            working = Data(working[(working.startIndex + offset + maskLen + length)...])

            if opcode == 0x8 {
                let closeFrame = Data([0x88, 0x00])
                conn.send(content: closeFrame, completion: .contentProcessed { _ in
                    conn.cancel()
                })
                removeConnection(conn)
                return
            } else if opcode == 0x9 {
                var pong = Data([0x8A, UInt8(min(125, payload.count))])
                pong.append(payload.prefix(125))
                conn.send(content: pong, completion: .contentProcessed { _ in })
            }
        }

        let remainingWsBuffer = working
        conn.receive(minimumIncompleteLength: 1, maximumLength: 65536) { [weak self] data, _, isComplete, error in
            guard let self else {
                return
            }
            if let data, !data.isEmpty {
                var next = remainingWsBuffer
                next.append(data)
                self.readWebSocketFrames(conn: conn, buffer: next)
                return
            }
            if isComplete || error != nil {
                conn.cancel()
                self.removeConnection(conn)
            }
        }
    }

    private func sendWebSocketTextFrame(_ text: String, on conn: NWConnection) {
        let payload = Data(text.utf8)
        var frame = Data([0x81])
        if payload.count < 126 {
            frame.append(UInt8(payload.count))
        } else if payload.count <= 65535 {
            frame.append(126)
            frame.append(UInt8((payload.count >> 8) & 0xFF))
            frame.append(UInt8(payload.count & 0xFF))
        } else {
            frame.append(127)
            let len64 = UInt64(payload.count)
            for shift in stride(from: 56, through: 0, by: -8) {
                frame.append(UInt8((len64 >> shift) & 0xFF))
            }
        }
        frame.append(payload)
        conn.send(content: frame, completion: .contentProcessed { _ in })
    }

    private func handleHttpRequest(method: String, target: String, headers: [String: String], body: Data) -> Data {
        let components = URLComponents(string: "http://localhost\(target)")
        let path = components?.path ?? target
        let queryItems = components?.queryItems ?? []

        let matchedGate: RequestGate? = lock.withLock {
            state.requests.append((method, path))
            if let gate = state.requestGate, !gate.triggered, gate.method == method, gate.path == path {
                gate.triggered = true
                return gate
            }
            return nil
        }
        if let matchedGate {
            matchedGate.entered.signal()
            matchedGate.release.wait()
        }

        guard headers["authorization"] == "Bearer \(expectedToken)" else {
            return jsonResponse(status: 401, object: ["error": "Unauthorized"])
        }

        if method == "GET" && path == "/v1/sync/delta" {
            let sinceRaw = queryItems.first(where: { $0.name == "since_seq" })?.value ?? "0"
            let sinceSeq = UInt64(sinceRaw) ?? 0
            let payload: [String: Any] = lock.withLock {
                var entries: [[String: Any]] = []
                var items: [[String: Any]] = []
                var configs: [[String: Any]] = []
                var seenItems: Set<String> = []
                var seenConfigs: Set<String> = []
                for entry in state.syncLog {
                    let seq = (entry["seq"] as? UInt64) ?? 0
                    if seq <= sinceSeq {
                        continue
                    }
                    entries.append(entry)
                    if let etype = entry["entity_type"] as? String,
                       etype == "item",
                       let eid = entry["entity_id"] as? String,
                       !seenItems.contains(eid),
                       let item = state.items[eid] {
                        seenItems.insert(eid)
                        items.append(item)
                    } else if let etype = entry["entity_type"] as? String,
                              etype == "config",
                              let eid = entry["entity_id"] as? String,
                              !seenConfigs.contains(eid),
                              let cfg = state.configs[eid] {
                        seenConfigs.insert(eid)
                        configs.append(cfg)
                    }
                }
                return [
                    "since_seq": sinceSeq,
                    "latest_seq": state.seq,
                    "has_more": false,
                    "entries": entries,
                    "entities": [
                        "items": items,
                        "folders": [Any](),
                        "tags": [Any](),
                        "config": configs,
                    ],
                ]
            }
            return jsonResponse(status: 200, object: payload)
        }

        if method == "POST" && path == "/v1/sync/push" {
            let queued: (status: Int, body: [String: Any])? = lock.withLock {
                if state.queuedPushResponses.isEmpty {
                    return nil
                }
                return state.queuedPushResponses.removeFirst()
            }
            if let queued {
                return jsonResponse(status: queued.status, object: queued.body)
            }
            let parsed = (try? JSONSerialization.jsonObject(with: body)) as? [String: Any]
            let mutations = (parsed?["mutations"] as? [[String: Any]]) ?? []
            let responseObj: [String: Any] = lock.withLock {
                var results: [[String: Any]] = []
                var conflicts: [[String: Any]] = []
                for m in mutations {
                    let cid = (m["client_mutation_id"] as? String) ?? ""
                    let etype = (m["entity_type"] as? String) ?? "item"
                    let eid = (m["entity_id"] as? String) ?? ""
                    let op = (m["op"] as? String) ?? "upsert"
                    if etype == "item" && op == "upsert", let data = m["data"] as? [String: Any] {
                        if let existing = state.items[eid] {
                            let curRev = (existing["revision"] as? Int)
                                ?? (existing["revision"] as? NSNumber)?.intValue
                                ?? 1
                            let baseRev = (m["base_revision"] as? Int)
                                ?? (m["base_revision"] as? NSNumber)?.intValue
                                ?? 0
                            if baseRev != curRev {
                                state.seq += 1
                                let seq = state.seq
                                let conflictId = "\(eid)-conflict-\(seq)"
                                var conflictItem = existing
                                conflictItem["id"] = conflictId
                                conflictItem["revision"] = 1
                                state.items[conflictId] = conflictItem
                                state.syncLog.append([
                                    "seq": seq,
                                    "entity_type": "item",
                                    "entity_id": conflictId,
                                    "op": "upsert",
                                    "payload": NSNull(),
                                    "created_at": 1_000,
                                ])
                                let conflictResult: [String: Any] = [
                                    "client_mutation_id": cid,
                                    "status": "conflict",
                                    "replayed": false,
                                    "entity_type": "item",
                                    "entity_id": eid,
                                    "op": "upsert",
                                    "seq": seq,
                                    "base_revision": baseRev,
                                    "current_revision": curRev,
                                    "conflict_item_id": conflictId,
                                    "conflict_item": conflictItem,
                                    "current_item": existing,
                                    "conflict": [
                                        "reason": "revision_mismatch",
                                        "base_revision": baseRev,
                                        "current_revision": curRev,
                                        "conflict_item_id": conflictId,
                                        "conflict_item": conflictItem,
                                        "current_item": existing,
                                    ],
                                ]
                                conflicts.append(conflictResult)
                                results.append(conflictResult)
                                continue
                            }
                        }
                        state.seq += 1
                        let seq = state.seq
                        let existingRev = (state.items[eid]?["revision"] as? Int)
                            ?? (state.items[eid]?["revision"] as? NSNumber)?.intValue
                            ?? 0
                        let nextRev = existingRev + 1
                        let blobSha = data["blob_sha256"]
                        let encryptionMode = (data["encryption_mode"] as? String) ?? "none"
                        let encryptionMeta = data["encryption_meta"] ?? NSNull()
                        let itemObj: [String: Any] = [
                            "id": eid,
                            "kind": data["kind"] ?? "markdown",
                            "mime_type": data["mime_type"] ?? "text/markdown",
                            "title": data["title"] ?? "",
                            "content_inline": data["content_inline"] ?? NSNull(),
                            "blob_sha256": blobSha ?? NSNull(),
                            "folder_id": data["folder_id"] ?? NSNull(),
                            "encryption_mode": encryptionMode,
                            "encryption_meta": encryptionMeta,
                            "ai_index_status": "pending",
                            "byte_size": 0,
                            "metadata": [String: Any](),
                            "pinned": data["pinned"] ?? false,
                            "revision": nextRev,
                            "created_at": 1_000,
                            "updated_at": 1_000,
                            "deleted_at": NSNull(),
                            "tags": [Any](),
                            "backlinks": [Any](),
                            "outgoing_links": [Any](),
                        ]
                        state.items[eid] = itemObj
                        var revList = state.revisions[eid] ?? []
                        revList.append([
                            "id": "rev-\(eid)-\(nextRev)",
                            "item_id": eid,
                            "revision": nextRev,
                            "kind": data["kind"] ?? "markdown",
                            "mime_type": data["mime_type"] ?? "text/markdown",
                            "title": data["title"] ?? "",
                            "content_inline": data["content_inline"] ?? NSNull(),
                            "blob_sha256": blobSha ?? NSNull(),
                            "metadata": [String: Any](),
                            "encryption_mode": encryptionMode,
                            "encryption_meta": encryptionMeta,
                            "actor": "sync",
                            "created_at": 1_000,
                        ])
                        state.revisions[eid] = revList
                        state.syncLog.append([
                            "seq": seq,
                            "entity_type": "item",
                            "entity_id": eid,
                            "op": "upsert",
                            "payload": NSNull(),
                            "created_at": 1_000,
                        ])
                        results.append([
                            "client_mutation_id": cid,
                            "status": "applied",
                            "replayed": false,
                            "entity_type": "item",
                            "entity_id": eid,
                            "op": "upsert",
                            "seq": seq,
                            "revision": nextRev,
                            "item": itemObj,
                        ])
                    } else {
                        state.seq += 1
                        let seq = state.seq
                        results.append([
                            "client_mutation_id": cid,
                            "status": "applied",
                            "replayed": false,
                            "entity_type": etype,
                            "entity_id": eid,
                            "op": op,
                            "seq": seq,
                        ])
                    }
                }
                return [
                    "results": results,
                    "conflicts": conflicts,
                    "latest_seq": state.seq,
                ]
            }
            return jsonResponse(status: 200, object: responseObj)
        }

        if method == "POST" && path == "/v1/blobs/presign" {
            let parsed = (try? JSONSerialization.jsonObject(with: body)) as? [String: Any]
            let sha = (parsed?["sha256"] as? String) ?? ""
            let mime = (parsed?["mime_type"] as? String) ?? "application/octet-stream"
            let byteSize = (parsed?["byte_size"] as? Int) ?? 0
            let r2Key = "blobs/\(sha.prefix(2))/\(sha.dropFirst(2).prefix(2))/\(sha)"
            let existing: (data: Data, mimeType: String)? = lock.withLock { state.blobs[sha] }
            if let existing {
                return jsonResponse(status: 200, object: [
                    "exists": true,
                    "deduplicated": true,
                    "sha256": sha,
                    "r2_key": r2Key,
                    "commit_url": "/v1/blobs/commit",
                    "blob": [
                        "sha256": sha,
                        "r2_key": r2Key,
                        "mime_type": existing.mimeType,
                        "byte_size": existing.data.count,
                        "is_encrypted": false,
                        "thumb_r2_key": NSNull(),
                        "created_at": 1_000,
                    ],
                ])
            }
            return jsonResponse(status: 200, object: [
                "exists": false,
                "deduplicated": false,
                "sha256": sha,
                "r2_key": r2Key,
                "mime_type": mime,
                "byte_size": byteSize,
                "upload_method": "PUT",
                "upload_url": "/v1/blobs/upload/\(sha)",
                "commit_url": "/v1/blobs/commit",
            ])
        }

        if method == "PUT" && path.hasPrefix("/v1/blobs/upload/") {
            let sha = String(path.dropFirst("/v1/blobs/upload/".count))
            let mime = headers["content-type"] ?? "application/octet-stream"
            let r2Key = "blobs/\(sha.prefix(2))/\(sha.dropFirst(2).prefix(2))/\(sha)"
            lock.withLock {
                state.stagedBlobs[sha] = (body, mime)
            }
            return jsonResponse(status: 201, object: [
                "sha256": sha,
                "r2_key": r2Key,
                "byte_size": body.count,
                "mime_type": mime,
                "deduplicated": false,
            ])
        }

        if method == "POST" && path == "/v1/blobs/commit" {
            let parsed = (try? JSONSerialization.jsonObject(with: body)) as? [String: Any]
            let sha = (parsed?["sha256"] as? String) ?? ""
            let mime = (parsed?["mime_type"] as? String) ?? "application/octet-stream"
            let isEncrypted = (parsed?["is_encrypted"] as? Bool) ?? false
            let thumbKey = parsed?["thumb_r2_key"] ?? NSNull()
            let committedData: Data? = lock.withLock {
                if let staged = state.stagedBlobs[sha] {
                    state.blobs[sha] = (staged.data, mime)
                    return staged.data
                }
                return state.blobs[sha]?.data
            }
            guard let committedData else {
                return jsonResponse(status: 404, object: ["error": "Uploaded blob not found"])
            }
            let r2Key = "blobs/\(sha.prefix(2))/\(sha.dropFirst(2).prefix(2))/\(sha)"
            return jsonResponse(status: 201, object: [
                "sha256": sha,
                "r2_key": r2Key,
                "mime_type": mime,
                "byte_size": committedData.count,
                "is_encrypted": isEncrypted,
                "thumb_r2_key": thumbKey,
                "created_at": 1_000,
                "deduplicated": false,
            ])
        }

        if method == "PUT" && path.hasPrefix("/v1/blobs/thumb/") {
            let sha = String(path.dropFirst("/v1/blobs/thumb/".count))
            let mime = headers["content-type"] ?? "image/webp"
            let r2Key = "thumbs/\(sha.prefix(2))/\(sha.dropFirst(2).prefix(2))/\(sha).webp"
            let digest = SHA256.hash(data: body).map { String(format: "%02x", $0) }.joined()
            let etag = "\"thumb-\(digest)\""
            let existed: Bool = lock.withLock {
                let had = state.thumbnails[sha] != nil
                state.thumbnails[sha] = (body, mime, etag)
                return had
            }
            return jsonResponse(status: existed ? 200 : 201, object: [
                "sha256": sha,
                "thumb_r2_key": r2Key,
                "byte_size": body.count,
                "mime_type": mime,
                "etag": etag,
            ])
        }

        if method == "GET" && path.hasPrefix("/v1/blobs/") && path.hasSuffix("/thumb") {
            let trimmed = String(path.dropFirst("/v1/blobs/".count))
            let sha = String(trimmed.dropLast("/thumb".count))
            let entry: (data: Data, mimeType: String, etag: String)? = lock.withLock {
                state.thumbnails[sha]
            }
            guard let entry else {
                return jsonResponse(status: 404, object: ["error": "Thumbnail not found"])
            }
            return httpResponse(
                status: 200,
                contentType: entry.mimeType,
                body: entry.data,
                extraHeaders: ["ETag": entry.etag]
            )
        }

        if method == "GET" && path.hasPrefix("/v1/blobs/") {
            let sha = String(path.dropFirst("/v1/blobs/".count))
            let entry: (data: Data, mimeType: String)? = lock.withLock {
                state.blobs[sha]
            }
            guard let entry else {
                return jsonResponse(status: 404, object: ["error": "Blob not found"])
            }
            return httpResponse(status: 200, contentType: entry.mimeType, body: entry.data)
        }

        if method == "GET" && path == "/v1/graph" {
            let folderFilter = queryItems.first(where: { $0.name == "folder_id" })?.value
            if folderFilter == "forbidden-folder" {
                return jsonResponse(status: 403, object: ["error": "Forbidden"])
            }
            if folderFilter == "missing-folder" {
                return jsonResponse(status: 404, object: ["error": "Folder not found"])
            }
            let payload: [String: Any] = lock.withLock {
                if let custom = state.remoteGraphResponse {
                    let rawNodes = (custom["nodes"] as? [[String: Any]]) ?? []
                    let rawEdges = (custom["edges"] as? [[String: Any]]) ?? []
                    let nodes: [[String: Any]]
                    if let folderFilter, !folderFilter.isEmpty {
                        nodes = rawNodes.filter { ($0["folder_id"] as? String) == folderFilter }
                    } else {
                        nodes = rawNodes
                    }
                    let nodeIds = Set(nodes.compactMap { $0["id"] as? String })
                    let edges = rawEdges.filter { edge in
                        guard let s = edge["source"] as? String,
                              let t = edge["target"] as? String else {
                            return false
                        }
                        return nodeIds.contains(s) && nodeIds.contains(t)
                    }
                    return ["nodes": nodes, "edges": edges]
                }
                return ["nodes": [Any](), "edges": [Any]()]
            }
            return jsonResponse(status: 200, object: payload)
        }

        if method == "POST" && path == "/v1/search" {
            let parsed = (try? JSONSerialization.jsonObject(with: body)) as? [String: Any]
            let query = (parsed?["query"] as? String) ?? ""
            let mode = (parsed?["mode"] as? String) ?? "hybrid"
            let folderFilter = parsed?["folder_id"] as? String
            let kindFilter = parsed?["kind"] as? String
            let limit = (parsed?["limit"] as? Int) ?? 20
            let offset = (parsed?["offset"] as? Int) ?? 0

            let responseObj: [String: Any] = lock.withLock {
                state.searchRequests.append((mode: mode, query: query, folderId: folderFilter))
                let filtered = state.remoteSearchResults.filter { hit in
                    if let folderFilter, !folderFilter.isEmpty,
                       (hit["folder_id"] as? String) != folderFilter {
                        return false
                    }
                    if let kindFilter, !kindFilter.isEmpty,
                       (hit["kind"] as? String) != kindFilter {
                        return false
                    }
                    return true
                }
                let sliced = Array(filtered.dropFirst(offset).prefix(limit))
                let modeUsed: String
                if let override = state.remoteSearchModeUsedOverride {
                    modeUsed = override
                } else {
                    switch mode {
                    case "keyword": modeUsed = "fts5_only"
                    case "semantic": modeUsed = "semantic"
                    default: modeUsed = "hybrid"
                    }
                }
                return [
                    "query": query,
                    "mode_requested": mode,
                    "mode_used": modeUsed,
                    "degraded": state.remoteSearchDegraded,
                    "total": filtered.count,
                    "limit": limit,
                    "offset": offset,
                    "results": sliced,
                ]
            }
            return jsonResponse(status: 200, object: responseObj)
        }

        if path.hasPrefix("/v1/ai/reindex/") {
            let itemId = String(path.dropFirst("/v1/ai/reindex/".count))
            lock.withLock {
                state.aiRequests.append((method: method, itemId: itemId))
            }
            if itemId == "remote-forbidden" {
                return jsonResponse(status: 403, object: ["error": "Forbidden"])
            }
            if method == "GET" {
                let statusObj: [String: Any]? = lock.withLock { state.aiStatuses[itemId] }
                guard let statusObj else {
                    return jsonResponse(status: 404, object: ["error": "Item not found"])
                }
                return jsonResponse(status: 200, object: statusObj)
            }
            if method == "POST" {
                let resultObj: [String: Any]? = lock.withLock {
                    guard var existing = state.aiStatuses[itemId] else {
                        return nil
                    }
                    let aiEnabled = (existing["ai_enabled"] as? Bool) ?? true
                    if !aiEnabled {
                        return [
                            "item_id": itemId,
                            "queued": false,
                            "ai_index_status": existing["ai_index_status"] ?? "disabled",
                            "reason": existing["policy_reason"] ?? "disabled_by_policy",
                        ]
                    }
                    existing["ai_index_status"] = "pending"
                    state.aiStatuses[itemId] = existing
                    return [
                        "item_id": itemId,
                        "queued": true,
                        "ai_index_status": "pending",
                        "reason": NSNull(),
                    ]
                }
                guard let resultObj else {
                    return jsonResponse(status: 404, object: ["error": "Item not found"])
                }
                return jsonResponse(status: 200, object: resultObj)
            }
        }

        if path.hasPrefix("/v1/config/") {
            let rawKey = String(path.dropFirst("/v1/config/".count))
            let key = (rawKey.removingPercentEncoding ?? rawKey).trimmingCharacters(in: .whitespacesAndNewlines)
            if key.isEmpty || key.count > 128 {
                return jsonResponse(status: 400, object: ["error": "Invalid config key"])
            }
            lock.withLock {
                state.configRequests.append((method: method, key: key))
            }
            if method == "GET" {
                let entry: [String: Any]? = lock.withLock { state.configs[key] }
                guard let entry else {
                    return jsonResponse(status: 404, object: ["error": "Config entry not found"])
                }
                return jsonResponse(status: 200, object: entry)
            }
            if method == "PUT" {
                guard let parsed = (try? JSONSerialization.jsonObject(with: body)) as? [String: Any],
                      let value = parsed["value"] else {
                    return jsonResponse(status: 400, object: ["error": "Config value is required"])
                }
                var baseRevision: UInt64?
                if let rawBase = parsed["base_revision"], !(rawBase is NSNull) {
                    guard let num = rawBase as? NSNumber,
                          CFGetTypeID(num) != CFBooleanGetTypeID(),
                          num.int64Value >= 1 else {
                        return jsonResponse(status: 400, object: ["error": "Invalid base_revision"])
                    }
                    baseRevision = num.uint64Value
                }
                let updatedAt = Int64(Date().timeIntervalSince1970 * 1000)
                let outcome: (status: Int, body: [String: Any]) = lock.withLock {
                    if let existing = state.configs[key] {
                        let existingRevision = (existing["revision"] as? UInt64)
                            ?? (existing["revision"] as? NSNumber)?.uint64Value
                            ?? 1
                        if let baseRevision, baseRevision != existingRevision {
                            return (
                                409,
                                [
                                    "error": "Config revision conflict",
                                    "current_revision": existingRevision,
                                    "base_revision": baseRevision,
                                ]
                            )
                        }
                        let nextRevision = existingRevision + 1
                        state.seq += 1
                        let seq = state.seq
                        let updated: [String: Any] = [
                            "key": key,
                            "value": value,
                            "revision": nextRevision,
                            "updated_at": updatedAt,
                        ]
                        state.configs[key] = updated
                        state.syncLog.append([
                            "seq": seq,
                            "entity_type": "config",
                            "entity_id": key,
                            "op": "upsert",
                            "payload": ["revision": nextRevision],
                            "created_at": updatedAt,
                        ])
                        return (200, updated)
                    } else {
                        if let baseRevision {
                            return (
                                409,
                                [
                                    "error": "Config entry not found for base_revision",
                                    "base_revision": baseRevision,
                                ]
                            )
                        }
                        state.seq += 1
                        let seq = state.seq
                        let created: [String: Any] = [
                            "key": key,
                            "value": value,
                            "revision": UInt64(1),
                            "updated_at": updatedAt,
                        ]
                        state.configs[key] = created
                        state.syncLog.append([
                            "seq": seq,
                            "entity_type": "config",
                            "entity_id": key,
                            "op": "upsert",
                            "payload": ["revision": 1],
                            "created_at": updatedAt,
                        ])
                        return (200, created)
                    }
                }
                return jsonResponse(status: outcome.status, object: outcome.body)
            }
        }

        if method == "GET" && path == "/v1/auth/passkeys" {
            let passkeys: [[String: Any]] = lock.withLock { state.passkeys }
            return jsonResponse(status: 200, object: ["passkeys": passkeys])
        }

        if method == "DELETE" && path.hasPrefix("/v1/auth/passkeys/") {
            let rawId = String(path.dropFirst("/v1/auth/passkeys/".count))
            let credentialId = (rawId.removingPercentEncoding ?? rawId).trimmingCharacters(in: .whitespacesAndNewlines)
            if credentialId.isEmpty {
                return jsonResponse(status: 400, object: ["error": "Passkey credential_id is required"])
            }
            let outcome: (status: Int, body: [String: Any]) = lock.withLock {
                if !state.isOwnerSessionToken {
                    return (
                        403,
                        [
                            "error": "Forbidden",
                            "message": "Revoking passkeys requires an owner session",
                        ]
                    )
                }
                guard let idx = state.passkeys.firstIndex(where: { ($0["credential_id"] as? String) == credentialId }) else {
                    return (404, ["error": "Passkey not found"])
                }
                state.passkeys.remove(at: idx)
                return (
                    200,
                    [
                        "ok": true,
                        "credential_id": credentialId,
                        "deleted": true,
                    ]
                )
            }
            return jsonResponse(status: outcome.status, object: outcome.body)
        }

        if method == "PUT" && path == "/v1/auth/password" {
            guard let parsed = (try? JSONSerialization.jsonObject(with: body)) as? [String: Any] else {
                return jsonResponse(status: 400, object: ["error": "Invalid JSON"])
            }
            let result: (status: Int, body: [String: Any], extraHeaders: [String: String]) = lock.withLock {
                if !state.isOwnerSessionToken {
                    return (
                        403,
                        [
                            "error": "Forbidden",
                            "message": "Changing password requires an owner session",
                        ],
                        [:]
                    )
                }
                if let retryAfter = state.passwordRateLimitRetryAfterSeconds {
                    return (
                        429,
                        [
                            "error": "Too many password attempts",
                            "retry_after_seconds": retryAfter,
                        ],
                        ["Retry-After": "\(retryAfter)"]
                    )
                }
                let currentPassword = parsed["current_password"] as? String ?? ""
                let newPassword = parsed["new_password"] as? String ?? ""
                let revokeOtherSessions = (parsed["revoke_other_sessions"] as? Bool) ?? true
                if currentPassword.isEmpty || newPassword.count < 8 || newPassword.count > 1024 {
                    return (400, ["error": "Validation failed"], [:])
                }
                if currentPassword != state.ownerPassword {
                    return (401, ["error": "Invalid current password"], [:])
                }
                state.ownerPassword = newPassword
                let revoked = revokeOtherSessions ? state.activeOtherSessions : 0
                if revokeOtherSessions {
                    state.activeOtherSessions = 0
                }
                let updatedAt = Int64(Date().timeIntervalSince1970 * 1000)
                return (
                    200,
                    [
                        "ok": true,
                        "updated_at": updatedAt,
                        "revoked_sessions": revoked,
                    ],
                    [:]
                )
            }
            let encoded = (try? JSONSerialization.data(withJSONObject: result.body)) ?? Data("{}".utf8)
            return httpResponse(
                status: result.status,
                contentType: "application/json",
                body: encoded,
                extraHeaders: result.extraHeaders
            )
        }

        if method == "GET" && path == "/v1/auth/vault/params" {
            let params: [String: Any]? = lock.withLock { state.vaultParams }
            if let params {
                return jsonResponse(status: 200, object: params)
            }
            return jsonResponse(status: 200, object: [
                "configured": false,
                "vault_kdf_salt": NSNull(),
                "vault_key_check": NSNull(),
                "updated_at": NSNull(),
            ])
        }

        if method == "PUT" && path == "/v1/auth/vault/setup" {
            guard let parsed = (try? JSONSerialization.jsonObject(with: body)) as? [String: Any] else {
                return jsonResponse(status: 400, object: ["error": "Invalid JSON"])
            }
            let outcome: (status: Int, body: [String: Any]) = lock.withLock {
                state.lastVaultSetupBody = parsed
                let overwrite = (parsed["overwrite"] as? Bool) == true
                if state.vaultParams != nil && !overwrite {
                    return (409, ["error": "Vault is already configured"])
                }
                var rekeyedCount = 0
                if let rekeyed = parsed["rekeyed_revisions"] as? [[String: Any]] {
                    if !rekeyed.isEmpty && !overwrite {
                        return (400, ["error": "rekeyed_revisions requires overwrite: true"])
                    }
                    for rr in rekeyed {
                        guard let revId = rr["id"] as? String,
                              let itemId = rr["item_id"] as? String,
                              let revNum = (rr["revision"] as? Int) ?? (rr["revision"] as? NSNumber)?.intValue,
                              let metaRaw = rr["encryption_meta_json"] as? String,
                              let metaData = metaRaw.data(using: .utf8),
                              let metaObj = try? JSONSerialization.jsonObject(with: metaData) else {
                            continue
                        }
                        if var revs = state.revisions[itemId] {
                            for idx in revs.indices {
                                let rowRevNum = (revs[idx]["revision"] as? Int)
                                    ?? (revs[idx]["revision"] as? NSNumber)?.intValue
                                if revs[idx]["id"] as? String == revId,
                                   rowRevNum == revNum,
                                   revs[idx]["encryption_mode"] as? String == "e2ee_v1" {
                                    revs[idx]["encryption_meta"] = metaObj
                                    if let content = rr["content_inline"] as? String {
                                        revs[idx]["content_inline"] = content
                                    }
                                    rekeyedCount += 1
                                }
                            }
                            state.revisions[itemId] = revs
                        }
                    }
                }
                let stored: [String: Any] = [
                    "configured": true,
                    "vault_kdf_salt": parsed["vault_kdf_salt"] ?? "",
                    "vault_key_check": parsed["vault_key_check"] ?? "",
                    "updated_at": Int64(Date().timeIntervalSince1970 * 1000),
                ]
                state.vaultParams = stored
                var resp = stored
                resp["rekeyed_revisions"] = rekeyedCount
                return (200, resp)
            }
            return jsonResponse(status: outcome.status, object: outcome.body)
        }

        if method == "GET" && path.hasPrefix("/v1/items/") && path.hasSuffix("/revisions") {
            let trimmed = String(path.dropFirst("/v1/items/".count))
            let itemId = String(trimmed.dropLast("/revisions".count))
            let payload: [String: Any]? = lock.withLock {
                if state.revisions[itemId] != nil || state.items[itemId] != nil {
                    return [
                        "item_id": itemId,
                        "revisions": state.revisions[itemId] ?? [],
                    ]
                }
                return nil
            }
            if let payload {
                return jsonResponse(status: 200, object: payload)
            }
            return jsonResponse(status: 404, object: ["error": "Item not found"])
        }

        return jsonResponse(status: 404, object: ["error": "Not found"])
    }

    private func jsonResponse(status: Int, object: [String: Any]) -> Data {
        let body = (try? JSONSerialization.data(withJSONObject: object)) ?? Data("{}".utf8)
        return httpResponse(status: status, contentType: "application/json", body: body)
    }

    private func httpResponse(status: Int, contentType: String, body: Data, extraHeaders: [String: String] = [:]) -> Data {
        let reason: String
        switch status {
        case 200: reason = "OK"
        case 201: reason = "Created"
        case 400: reason = "Bad Request"
        case 401: reason = "Unauthorized"
        case 403: reason = "Forbidden"
        case 404: reason = "Not Found"
        case 409: reason = "Conflict"
        case 429: reason = "Too Many Requests"
        case 503: reason = "Service Unavailable"
        default: reason = "Status"
        }
        var headerText = "HTTP/1.1 \(status) \(reason)\r\nContent-Type: \(contentType)\r\nContent-Length: \(body.count)\r\n"
        for (k, v) in extraHeaders {
            headerText += "\(k): \(v)\r\n"
        }
        headerText += "\r\n"
        var out = Data(headerText.utf8)
        out.append(body)
        return out
    }
}
