// SPDX-License-Identifier: MIT
// Cross-device reading-state sync models, endpoint- and username-bound Keychain
// credential store (with in-memory fallback), and HTTPS-only no-redirect
// URLSession WebDAV transport for portable-sync2 (Windows Desktop 2.0 schema v2).
import Foundation
import Security

enum PortableSyncBackend: Int, Codable, Equatable {
    case none = 0
    case folder = 1
    case webdav = 2
}

struct PortableSyncConflict: Codable, Identifiable, Equatable {
    let bookId: String
    let itemId: String
    let kind: String
    let winnerUpdatedAt: Int64
    let winnerDeviceId: String
    let loserUpdatedAt: Int64
    let loserDeviceId: String
    let loserColor: String
    let loserText: String
    let detectedAt: Int64

    var id: String {
        "\(bookId)|\(itemId)|\(loserDeviceId)|\(loserUpdatedAt)"
    }
}

struct PortableSyncStatus: Codable, Equatable {
    let enabled: Bool
    let backend: Int
    let folderPath: String
    let webdavUrl: String
    let username: String
    let accountId: String
    let deviceId: String
    let hasStoredCredential: Bool
    let seq: Int64
    let lastSyncAt: Int64
    let lastSummary: String
    let lastError: String
    let baselineBookCount: Int
    let redactedCount: Int
    let editedMetaCount: Int
    let conflicts: [PortableSyncConflict]

    var backendKind: PortableSyncBackend {
        PortableSyncBackend(rawValue: backend) ?? .none
    }

    static let empty = PortableSyncStatus(
        enabled: false, backend: 0, folderPath: "", webdavUrl: "", username: "",
        accountId: "", deviceId: "", hasStoredCredential: false, seq: 0,
        lastSyncAt: 0, lastSummary: "", lastError: "", baselineBookCount: 0,
        redactedCount: 0, editedMetaCount: 0, conflicts: [])
}

struct PortableSyncApplyReport: Codable, Equatable {
    let booksUpdated: Int
    let annotationsAdded: Int
    let annotationsUpdated: Int
    let annotationsRemoved: Int
    let bookmarksAdded: Int
    let bookmarksRemoved: Int
    let keptConcurrent: Int
}

struct PortableSyncReport: Codable, Equatable {
    let ok: Bool
    let cancelled: Bool
    let uploadedBytes: Int64
    let remoteDevices: Int
    let remoteSkipped: Int
    let booksPushed: Int
    let booksPulled: Int
    let notesMerged: Int
    let tombstonesApplied: Int
    let conflictsKept: Int
    let readingUpdated: Int
    let metaUpdated: Int
    let completedAt: Int64
    let summary: String
    let error: String
    let apply: PortableSyncApplyReport
}

// MARK: - Endpoint- and username-bound Keychain credential store

private struct BoundCredentialEnvelope: Codable {
    let endpoint: String
    let username: String
    let authorizationBase64: String
}

enum SyncCredentialSaveOutcome: Equatable {
    case savedKeychain
    case memoryOnly(reason: String)
}

final class SyncCredentialStore {
    private static let service = "org.exreader.reader2.sync2"
    private static let maxSecretBytes = 4096

    private let lock = NSLock()
    private var boundAccountId = ""
    private var boundEndpoint = ""
    private var boundUsername = ""
    private var memoryAuth: [UInt8]?

    deinit {
        clearMemory()
    }

    static func buildBasicAuthorization(username: String, password: String) throws -> [UInt8] {
        guard !username.contains(":"),
              !username.contains("\r"), !username.contains("\n"), !username.utf8.contains(0),
              !password.contains("\r"), !password.contains("\n"), !password.utf8.contains(0) else {
            throw ioError("用户名或密码包含不支持的字符")
        }
        var pair = Array((username + ":" + password).utf8)
        defer { wipe(&pair) }
        let encoded = Data(pair).base64EncodedString()
        let header = Array(("Basic " + encoded).utf8)
        guard header.count <= maxSecretBytes else {
            throw ioError("授权信息过长")
        }
        return header
    }

    static func wipe(_ bytes: inout [UInt8]) {
        guard !bytes.isEmpty else { return }
        bytes.withUnsafeMutableBytes { raw in
            guard raw.count > 0 else { return }
            raw.initializeMemory(as: UInt8.self, repeating: 0)
        }
        bytes.removeAll(keepingCapacity: false)
    }

    private func wipeMemoryLocked() {
        if var existing = memoryAuth {
            Self.wipe(&existing)
        }
        memoryAuth = nil
        boundAccountId = ""
        boundEndpoint = ""
        boundUsername = ""
    }

    func clearMemory() {
        lock.lock()
        defer { lock.unlock() }
        wipeMemoryLocked()
    }

    func save(accountId: String, endpoint: String, username: String,
              authorization: [UInt8], persistKeychain: Bool) -> SyncCredentialSaveOutcome {
        guard !accountId.isEmpty, !endpoint.isEmpty, !authorization.isEmpty,
              authorization.count <= Self.maxSecretBytes else {
            return .memoryOnly(reason: "凭据参数无效，仅保留在本次运行")
        }
        lock.lock()
        defer { lock.unlock() }

        if boundEndpoint != endpoint || boundUsername != username || boundAccountId != accountId {
            wipeMemoryLocked()
        }

        var persisted = false
        var keychainNote = "凭据仅保留在本次运行中"
        if persistKeychain {
            let envelope = BoundCredentialEnvelope(
                endpoint: endpoint,
                username: username,
                authorizationBase64: Data(authorization).base64EncodedString())
            if let encoded = try? JSONEncoder().encode(envelope) {
                let status = putKeychainItem(accountId: accountId, data: encoded)
                if status == errSecSuccess {
                    persisted = true
                } else {
                    keychainNote = "系统钥匙串暂不可用（\(status)），已安全回退为仅本次内存使用"
                }
            }
        } else {
            _ = deleteKeychainItem(accountId: accountId)
        }

        wipeMemoryLocked()
        boundAccountId = accountId
        boundEndpoint = endpoint
        boundUsername = username
        memoryAuth = authorization
        return persisted ? .savedKeychain : .memoryOnly(reason: keychainNote)
    }

    func load(accountId: String, endpoint: String, username: String) throws -> [UInt8] {
        guard !endpoint.isEmpty else {
            throw ioError("请先配置 HTTPS WebDAV 地址")
        }
        lock.lock()
        defer { lock.unlock() }
        if let auth = memoryAuth,
           boundAccountId == accountId,
           boundEndpoint == endpoint,
           boundUsername == username {
            return auth
        }
        guard !accountId.isEmpty else {
            throw ioError("请输入云盘凭据")
        }
        var resultData: Data?
        let status = copyKeychainItem(accountId: accountId, out: &resultData)
        guard status == errSecSuccess, var data = resultData else {
            if status == errSecItemNotFound {
                throw ioError("未找到已保存的凭据，请重新输入密码")
            }
            throw ioError("系统钥匙串暂不可用，请解锁设备或重新输入密码（仅本次使用）")
        }
        defer {
            data.withUnsafeMutableBytes { raw in
                guard raw.count > 0 else { return }
                raw.initializeMemory(as: UInt8.self, repeating: 0)
            }
        }
        guard let envelope = try? JSONDecoder().decode(BoundCredentialEnvelope.self, from: data),
              envelope.endpoint == endpoint,
              envelope.username == username,
              let decoded = Data(base64Encoded: envelope.authorizationBase64),
              decoded.count > 0, decoded.count <= Self.maxSecretBytes else {
            // Never send a stored secret to a mismatched endpoint or username.
            throw ioError("已保存凭据与当前地址或用户名不匹配，请重新输入")
        }
        return [UInt8](decoded)
    }

    func hasMemoryCredential(accountId: String, endpoint: String, username: String) -> Bool {
        lock.lock()
        defer { lock.unlock() }
        return memoryAuth != nil &&
            boundAccountId == accountId &&
            boundEndpoint == endpoint &&
            boundUsername == username
    }

    func forget(accountId: String) {
        lock.lock()
        defer { lock.unlock() }
        wipeMemoryLocked()
        if !accountId.isEmpty {
            _ = deleteKeychainItem(accountId: accountId)
        }
    }

    private func baseQuery(accountId: String) -> [String: Any] {
        [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: Self.service,
            kSecAttrAccount as String: accountId
        ]
    }

    private func putKeychainItem(accountId: String, data: Data) -> OSStatus {
        let query = baseQuery(accountId: accountId)
        SecItemDelete(query as CFDictionary)
        var addQuery = query
        addQuery[kSecValueData as String] = data
        addQuery[kSecAttrAccessible as String] = kSecAttrAccessibleWhenUnlockedThisDeviceOnly
        return SecItemAdd(addQuery as CFDictionary, nil)
    }

    private func copyKeychainItem(accountId: String, out: inout Data?) -> OSStatus {
        var query = baseQuery(accountId: accountId)
        query[kSecReturnData as String] = true
        query[kSecMatchLimit as String] = kSecMatchLimitOne
        var item: CFTypeRef?
        let status = SecItemCopyMatching(query as CFDictionary, &item)
        if status == errSecSuccess, let data = item as? Data {
            out = data
        }
        return status
    }

    private func deleteKeychainItem(accountId: String) -> OSStatus {
        SecItemDelete(baseQuery(accountId: accountId) as CFDictionary)
    }
}

// MARK: - HTTPS-only, no-redirect URLSession WebDAV transport

final class PortableSyncDavTransport: NSObject, EXR2DavTransport, URLSessionDataDelegate {
    private static let maxXmlBytes = 4 * 1024 * 1024
    private static let maxSnapshotBytes = 8 * 1024 * 1024
    private static let syncRootDir = "exreader-sync-v2"
    private static let syncDevicesDir = "devices"
    private static let syncSnapshotFile = "snapshot.json"
    private static let propfindBody = Data(
        ("<?xml version=\"1.0\" encoding=\"utf-8\"?>"
         + "<d:propfind xmlns:d=\"DAV:\"><d:prop><d:resourcetype/>"
         + "<d:getcontentlength/><d:getetag/></d:prop></d:propfind>").utf8)

    private let expectedRootUrl: String
    private let expectedOrigin: URL
    private let stateLock = NSLock()
    private var authorizationBytes: [UInt8]
    private var cancelled = false
    private var activeTask: URLSessionDataTask?
    private var activeBuffer = Data()
    private var activeLimit = 0
    private var activeResponse: HTTPURLResponse?
    private var activeError: Error?
    private var activeSemaphore: DispatchSemaphore?
    private var _session: URLSession?

    private func currentSession() -> URLSession {
        stateLock.lock()
        defer { stateLock.unlock() }
        if let existing = _session { return existing }
        let config = URLSessionConfiguration.ephemeral
        config.httpCookieStorage = nil
        config.urlCache = nil
        config.httpShouldSetCookies = false
        config.requestCachePolicy = .reloadIgnoringLocalAndRemoteCacheData
        config.timeoutIntervalForRequest = 25
        config.timeoutIntervalForResource = 35
        config.waitsForConnectivity = false
        let created = URLSession(configuration: config, delegate: self, delegateQueue: nil)
        _session = created
        return created
    }

    init(validatedRootUrl: String, authorization: [UInt8]) throws {
        let normalized = try EXR2CoreBridge.syncValidateUrl(validatedRootUrl)
        guard let url = URL(string: normalized),
              let scheme = url.scheme?.lowercased(), scheme == "https",
              url.host != nil else {
            throw ioError("仅允许有效的 HTTPS WebDAV 地址")
        }
        expectedRootUrl = normalized
        expectedOrigin = url
        authorizationBytes = authorization
        super.init()
    }

    deinit {
        clearCredentials()
    }

    func cancel() {
        stateLock.lock()
        cancelled = true
        let task = activeTask
        let sem = activeSemaphore
        let existingSession = _session
        _session = nil
        if activeError == nil {
            activeError = ioError("同步已取消")
        }
        stateLock.unlock()
        task?.cancel()
        existingSession?.invalidateAndCancel()
        sem?.signal()
    }

    func clearCredentials() {
        stateLock.lock()
        SyncCredentialStore.wipe(&authorizationBytes)
        let task = activeTask
        let existingSession = _session
        _session = nil
        stateLock.unlock()
        task?.cancel()
        existingSession?.invalidateAndCancel()
    }

    private func isCancelledNow() -> Bool {
        stateLock.lock()
        defer { stateLock.unlock() }
        return cancelled
    }

    private func resolveBoundURL(rootURL: String, relativePath: String) throws -> URL {
        if isCancelledNow() { throw ioError("同步已取消") }
        guard rootURL == expectedRootUrl else {
            throw ioError("请求地址与已绑定的 WebDAV 端点不一致")
        }
        guard let target = URL(string: expectedRootUrl + relativePath),
              let scheme = target.scheme?.lowercased(), scheme == "https",
              let targetHost = target.host?.lowercased(),
              let originHost = expectedOrigin.host?.lowercased(),
              targetHost == originHost,
              effectivePort(target) == effectivePort(expectedOrigin),
              target.user == nil, target.password == nil,
              target.query == nil, target.fragment == nil,
              target.path.hasPrefix(expectedOrigin.path) else {
            throw ioError("拒绝跨源、非 HTTPS 或越界的 WebDAV 请求")
        }
        return target
    }

    private func effectivePort(_ url: URL) -> Int {
        if let port = url.port { return port }
        return url.scheme?.lowercased() == "https" ? 443 : 80
    }

    private func makeRequest(url: URL, method: String, body: Data? = nil,
                             contentType: String? = nil,
                             extraHeaders: [String: String] = [:]) -> URLRequest {
        var request = URLRequest(url: url, cachePolicy: .reloadIgnoringLocalAndRemoteCacheData,
                                 timeoutInterval: 25)
        request.httpMethod = method
        request.setValue("identity", forHTTPHeaderField: "Accept-Encoding")
        request.setValue("no-store", forHTTPHeaderField: "Cache-Control")
        for (key, value) in extraHeaders {
            request.setValue(value, forHTTPHeaderField: key)
        }
        if let contentType {
            request.setValue(contentType, forHTTPHeaderField: "Content-Type")
        }
        if let body {
            request.httpBody = body
        }
        stateLock.lock()
        let authBytes = authorizationBytes
        stateLock.unlock()
        if !authBytes.isEmpty, let header = String(bytes: authBytes, encoding: .utf8) {
            request.setValue(header, forHTTPHeaderField: "Authorization")
        }
        return request
    }

    private func execute(_ request: URLRequest, maxBytes: Int) throws -> (status: Int, data: Data) {
        if isCancelledNow() { throw ioError("同步已取消") }
        let activeSession = currentSession()
        let semaphore = DispatchSemaphore(value: 0)
        stateLock.lock()
        activeBuffer = Data()
        activeLimit = maxBytes
        activeResponse = nil
        activeError = nil
        activeSemaphore = semaphore
        let task = activeSession.dataTask(with: request)
        activeTask = task
        stateLock.unlock()
        task.resume()

        let waitResult = semaphore.wait(timeout: .now() + 36)
        stateLock.lock()
        let resp = activeResponse
        let data = activeBuffer
        let err = activeError
        let wasCancelled = cancelled
        activeTask = nil
        activeSemaphore = nil
        activeBuffer = Data()
        activeResponse = nil
        activeError = nil
        stateLock.unlock()

        if waitResult == .timedOut {
            task.cancel()
            throw ioError("WebDAV 请求超时，请稍后重试")
        }
        if wasCancelled {
            throw ioError("同步已取消")
        }
        if let err {
            throw err
        }
        guard let http = resp else {
            throw ioError("未收到有效的 HTTPS 响应")
        }
        let code = http.statusCode
        if code >= 300 && code < 400 {
            throw ioError("服务器返回重定向（HTTP \(code)），已出于安全原因拒绝跳转")
        }
        return (code, data)
    }

    private func throwForStatus(_ code: Int, action: String) throws {
        if code == 401 || code == 403 {
            throw ioError("凭据无效或无权访问（HTTP \(code)），请重新输入")
        }
        if code == 507 {
            throw ioError("云盘空间不足（HTTP 507）")
        }
        if code >= 400 {
            throw ioError("\(action)失败（HTTP \(code)）")
        }
    }

    private func ensureCollection(rootURL: String, relativeDir: String) throws {
        let url = try resolveBoundURL(rootURL: rootURL, relativePath: relativeDir)
        let request = makeRequest(url: url, method: "MKCOL")
        let (code, _) = try execute(request, maxBytes: 64 * 1024)
        if code == 200 || code == 201 || code == 204 || code == 405 {
            return
        }
        try throwForStatus(code, action: "创建同步目录")
    }

    private static func isValidDeviceSegment(_ deviceID: String) -> Bool {
        deviceID.utf8.count >= 8 && deviceID.utf8.count <= 64 &&
            deviceID.utf8.allSatisfy { ($0 >= 48 && $0 <= 57) || ($0 >= 97 && $0 <= 102) }
    }

    // MARK: - EXR2DavTransport

    func propfind(rootURL: String) throws -> String {
        let url = try resolveBoundURL(
            rootURL: rootURL,
            relativePath: "\(Self.syncRootDir)/\(Self.syncDevicesDir)/")
        let request = makeRequest(
            url: url,
            method: "PROPFIND",
            body: Self.propfindBody,
            contentType: "application/xml; charset=utf-8",
            extraHeaders: ["Depth": "1"])
        let (code, data) = try execute(request, maxBytes: Self.maxXmlBytes)
        if code == 404 { return "" }
        if code == 207 || code == 200 {
            guard let text = String(data: data, encoding: .utf8) else {
                throw ioError("远端设备列表不是有效 UTF-8")
            }
            return text
        }
        try throwForStatus(code, action: "读取远端设备列表")
        return ""
    }

    func getSnapshot(rootURL: String, deviceID: String) throws -> String {
        guard Self.isValidDeviceSegment(deviceID) else {
            throw ioError("远端设备 ID 无效")
        }
        let url = try resolveBoundURL(
            rootURL: rootURL,
            relativePath: "\(Self.syncRootDir)/\(Self.syncDevicesDir)/\(deviceID)/\(Self.syncSnapshotFile)")
        let request = makeRequest(url: url, method: "GET")
        let (code, data) = try execute(request, maxBytes: Self.maxSnapshotBytes)
        if code == 404 {
            throw NSError(domain: EXR2BridgeErrorDomain, code: EXR2DavErrorNotFound,
                          userInfo: [NSLocalizedDescriptionKey: "远端快照不存在"])
        }
        if code >= 200 && code < 300 {
            guard let text = String(data: data, encoding: .utf8) else {
                throw ioError("远端快照不是有效 UTF-8")
            }
            return text
        }
        try throwForStatus(code, action: "下载远端快照")
        return ""
    }

    func putSnapshot(rootURL: String, deviceID: String, json: String) throws {
        guard Self.isValidDeviceSegment(deviceID) else {
            throw ioError("本机设备 ID 无效")
        }
        let payload = Data(json.utf8)
        guard payload.count <= Self.maxSnapshotBytes else {
            throw ioError("本机同步快照超过 8 MiB 上限")
        }
        try ensureCollection(rootURL: rootURL, relativeDir: "\(Self.syncRootDir)/")
        try ensureCollection(rootURL: rootURL, relativeDir: "\(Self.syncRootDir)/\(Self.syncDevicesDir)/")
        try ensureCollection(rootURL: rootURL,
                             relativeDir: "\(Self.syncRootDir)/\(Self.syncDevicesDir)/\(deviceID)/")
        let url = try resolveBoundURL(
            rootURL: rootURL,
            relativePath: "\(Self.syncRootDir)/\(Self.syncDevicesDir)/\(deviceID)/\(Self.syncSnapshotFile)")
        let request = makeRequest(
            url: url,
            method: "PUT",
            body: payload,
            contentType: "application/json; charset=utf-8")
        let (code, _) = try execute(request, maxBytes: 64 * 1024)
        if code >= 200 && code < 300 { return }
        try throwForStatus(code, action: "上传本机快照")
    }

    // MARK: - URLSessionDataDelegate

    func urlSession(_ session: URLSession,
                    task: URLSessionTask,
                    willPerformHTTPRedirection response: HTTPURLResponse,
                    newRequest request: URLRequest,
                    completionHandler: @escaping (URLRequest?) -> Void) {
        stateLock.lock()
        activeError = ioError("服务器返回重定向（HTTP \(response.statusCode)），已出于安全原因拒绝跳转")
        stateLock.unlock()
        completionHandler(nil)
    }

    func urlSession(_ session: URLSession,
                    dataTask: URLSessionDataTask,
                    didReceive response: URLResponse,
                    completionHandler: @escaping (URLSession.ResponseDisposition) -> Void) {
        guard let http = response as? HTTPURLResponse else {
            stateLock.lock()
            activeError = ioError("收到非 HTTP 响应")
            stateLock.unlock()
            completionHandler(.cancel)
            return
        }
        stateLock.lock()
        activeResponse = http
        let limit = activeLimit
        stateLock.unlock()
        if http.statusCode >= 300 && http.statusCode < 400 {
            stateLock.lock()
            activeError = ioError("服务器返回重定向（HTTP \(http.statusCode)），已出于安全原因拒绝跳转")
            stateLock.unlock()
            completionHandler(.cancel)
            return
        }
        if http.expectedContentLength > Int64(limit) {
            stateLock.lock()
            activeError = ioError("远端响应超出大小上限")
            stateLock.unlock()
            completionHandler(.cancel)
            return
        }
        completionHandler(.allow)
    }

    func urlSession(_ session: URLSession, dataTask: URLSessionDataTask, didReceive data: Data) {
        stateLock.lock()
        if activeBuffer.count + data.count > activeLimit {
            activeError = ioError("远端响应超出大小上限")
            stateLock.unlock()
            dataTask.cancel()
            return
        }
        activeBuffer.append(data)
        stateLock.unlock()
    }

    func urlSession(_ session: URLSession, task: URLSessionTask, didCompleteWithError error: Error?) {
        stateLock.lock()
        if activeError == nil, let error {
            let ns = error as NSError
            if ns.domain == NSURLErrorDomain && ns.code == NSURLErrorCancelled {
                activeError = ioError(cancelled ? "同步已取消" : "WebDAV 请求已取消")
            } else if ns.domain == NSURLErrorDomain &&
                (ns.code == NSURLErrorServerCertificateUntrusted ||
                 ns.code == NSURLErrorServerCertificateHasBadDate ||
                 ns.code == NSURLErrorServerCertificateHasUnknownRoot ||
                 ns.code == NSURLErrorServerCertificateNotYetValid ||
                 ns.code == NSURLErrorClientCertificateRejected ||
                 ns.code == NSURLErrorSecureConnectionFailed) {
                activeError = ioError("TLS 证书校验失败，请检查服务器证书")
            } else {
                // Never include request headers or credentials in error descriptions.
                activeError = ioError("网络请求失败：\(ns.localizedDescription)")
            }
        }
        let sem = activeSemaphore
        stateLock.unlock()
        sem?.signal()
    }
}
