import ActivityKit
import CryptoKit
import Foundation
import Security

@available(iOS 16.2, *)
struct Agent: ActivityAttributes {
  struct ContentState: Codable, Hashable {
    let phase: String
    let line: String
  }
  let session: String
  let computer: String
  let title: String
  let project: String
  let since: Date
  let identifier: UUID

  private static var service: [String: Any]? {
    guard let group = Bundle.main.object(forInfoDictionaryKey: "TrackingGroup") as? String else { return nil }
    return [kSecClass as String: kSecClassGenericPassword, kSecAttrAccessGroup as String: group,
            kSecAttrService as String: "ArcCode.Activity"]
  }

  private var query: [String: Any]? {
    guard var item = Self.service else { return nil }
    item[kSecAttrAccount as String] = identifier.uuidString
    return item
  }

  static func prune(keeping ids: Set<String>) {
    guard var search = service else { return }
    search[kSecMatchLimit as String] = kSecMatchLimitAll
    search[kSecReturnAttributes as String] = true
    var found: CFTypeRef?
    guard SecItemCopyMatching(search as CFDictionary, &found) == errSecSuccess,
          let items = found as? [[String: Any]] else { return }
    for item in items {
      guard let id = item[kSecAttrAccount as String] as? String, !ids.contains(id), var remove = service else { continue }
      remove[kSecAttrAccount as String] = id
      SecItemDelete(remove as CFDictionary)
    }
  }

  func createKey() -> Bool {
    guard var item = query else { return false }
    item[kSecValueData as String] = SymmetricKey(size: .bits256).withUnsafeBytes { Data($0) }
    item[kSecAttrAccessible as String] = kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
    return SecItemAdd(item as CFDictionary, nil) == errSecSuccess
  }

  func forget() {
    if let item = query { SecItemDelete(item as CFDictionary) }
  }

  var key: Data? {
    guard var item = query else { return nil }
    item[kSecReturnData as String] = true
    var value: CFTypeRef?
    guard SecItemCopyMatching(item as CFDictionary, &value) == errSecSuccess else { return nil }
    return value as? Data
  }

  func detail(_ line: String) -> String? {
    guard !line.isEmpty, let bytes = Data(base64Encoded: line), let key,
          let box = try? AES.GCM.SealedBox(combined: bytes),
          let clear = try? AES.GCM.open(box, using: SymmetricKey(data: key)), !clear.isEmpty else { return nil }
    return String(data: clear, encoding: .utf8)
  }
}
