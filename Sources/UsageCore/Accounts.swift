import Foundation

/// The logged-in account Claude Code shows lives in `oauthAccount` of ~/.claude.json;
/// switching accounts swaps it together with the Keychain credentials.
public func oauthAccount(fromClaudeJSON data: Data) -> [String: Any]? {
    let root = try? JSONSerialization.jsonObject(with: data) as? [String: Any]
    return root?["oauthAccount"] as? [String: Any]
}

public func email(ofOauthAccount account: [String: Any]?) -> String? {
    account?["emailAddress"] as? String
}

/// Replaces only `oauthAccount`, keeping every other key Claude Code stores in the file.
public func replacingOauthAccount(_ account: [String: Any], inClaudeJSON data: Data) throws -> Data {
    guard var root = try JSONSerialization.jsonObject(with: data) as? [String: Any] else {
        throw CocoaError(.fileReadCorruptFile)
    }
    root["oauthAccount"] = account
    return try JSONSerialization.data(withJSONObject: root, options: [.prettyPrinted])
}

public func hexString(_ data: Data) -> String {
    data.map { String(format: "%02x", $0) }.joined()
}

/// `security find-generic-password -w` prints the data as text, or as hex when it is not
/// printable. Everything this app stores is JSON, which starts with "{".
public func keychainData(fromOutput output: Data) -> Data {
    let text = String(decoding: output, as: UTF8.self).trimmingCharacters(in: .whitespacesAndNewlines)
    if text.hasPrefix("{") { return Data(text.utf8) }
    var bytes = [UInt8]()
    var index = text.startIndex
    while index < text.endIndex, let next = text.index(index, offsetBy: 2, limitedBy: text.endIndex),
          let byte = UInt8(text[index..<next], radix: 16) {
        bytes.append(byte)
        index = next
    }
    return index == text.endIndex ? Data(bytes) : Data(text.utf8)
}

/// One saved account: Claude Code's raw Keychain credentials plus its `oauthAccount`.
public struct SavedAccount {
    public let credentials: Data
    public let oauthAccount: [String: Any]

    public init(credentials: Data, oauthAccount: [String: Any]) {
        self.credentials = credentials
        self.oauthAccount = oauthAccount
    }

    public var email: String? { UsageCore.email(ofOauthAccount: oauthAccount) }

    public func encoded() throws -> Data {
        try JSONSerialization.data(withJSONObject: [
            "credentials": String(decoding: credentials, as: UTF8.self),
            "oauthAccount": oauthAccount,
        ])
    }

    public static func decode(_ data: Data) -> SavedAccount? {
        guard let root = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              let credentials = root["credentials"] as? String,
              let account = root["oauthAccount"] as? [String: Any] else { return nil }
        return SavedAccount(credentials: Data(credentials.utf8), oauthAccount: account)
    }
}
