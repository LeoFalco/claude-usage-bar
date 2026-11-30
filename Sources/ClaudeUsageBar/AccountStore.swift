import Foundation
import UsageCore

/// Keeps a copy of each account Claude Code has been logged in with, and swaps the active
/// one. The swap is always the user's click: the app never rotates accounts on its own.
enum AccountStore {
    static let claudeService = "Claude Code-credentials"
    static let savedService = "Claude Usage Bar account"
    static let claudeJSON = FileManager.default.homeDirectoryForCurrentUser.appendingPathComponent(".claude.json")
    private static let listKey = "savedAccounts"

    static var savedEmails: [String] {
        get { UserDefaults.standard.stringArray(forKey: listKey) ?? [] }
        set { UserDefaults.standard.set(newValue, forKey: listKey) }
    }

    static func activeAccount() -> SavedAccount? {
        guard let credentials = readKeychain(service: claudeService, account: nil),
              let json = try? Data(contentsOf: claudeJSON),
              let account = oauthAccount(fromClaudeJSON: json) else { return nil }
        return SavedAccount(credentials: credentials, oauthAccount: account)
    }

    /// Snapshots the active account, so its latest refresh token is what a later switch restores.
    @discardableResult
    static func saveActive() -> String? {
        guard let active = activeAccount(), let email = active.email,
              let data = try? active.encoded() else { return nil }
        if readKeychain(service: savedService, account: email) != data {
            guard writeKeychain(service: savedService, account: email, data: data) else { return nil }
        }
        if !savedEmails.contains(email) { savedEmails = (savedEmails + [email]).sorted() }
        return email
    }

    static func switchTo(_ email: String) throws {
        guard saveActive() != nil else { throw UsageError("Could not save the current account first") }
        guard let stored = readKeychain(service: savedService, account: email),
              let target = SavedAccount.decode(stored) else { throw UsageError("No saved login for \(email)") }
        let previous = readKeychain(service: claudeService, account: nil)
        guard writeKeychain(service: claudeService, account: NSUserName(), data: target.credentials) else {
            throw UsageError("Could not write the Claude Code Keychain item")
        }
        do {
            let json = try Data(contentsOf: claudeJSON)
            try replacingOauthAccount(target.oauthAccount, inClaudeJSON: json).write(to: claudeJSON, options: .atomic)
        } catch {
            // Keep Keychain and ~/.claude.json on the same account.
            if let previous { writeKeychain(service: claudeService, account: NSUserName(), data: previous) }
            throw UsageError("Could not update ~/.claude.json: \(error.localizedDescription)")
        }
    }

    static func forget(_ email: String) {
        _ = runSecurity(["delete-generic-password", "-s", savedService, "-a", email])
        savedEmails.removeAll { $0 == email }
    }

    /// /usr/bin/security reuses the item's existing ACL, so there is no extra Keychain prompt.
    static func readKeychain(service: String, account: String?) -> Data? {
        var args = ["find-generic-password", "-s", service]
        if let account { args += ["-a", account] }
        let (status, output) = runSecurity(args + ["-w"])
        return status == 0 ? keychainData(fromOutput: output) : nil
    }

    /// The secret goes through stdin (`security -i`) so `ps` does not show it. That stdin caps a
    /// line near 4 KB, and an OAuth login is bigger, so past it the hex goes in argv, as Claude Code does.
    @discardableResult
    static func writeKeychain(service: String, account: String, data: Data) -> Bool {
        let hex = hexString(data)
        let command = "add-generic-password -U -a \"\(account)\" -s \"\(service)\" -X \(hex)\n"
        if command.utf8.count < 4000 {
            _ = runSecurity(["-i"], input: Data(command.utf8))
        } else {
            _ = runSecurity(["add-generic-password", "-U", "-a", account, "-s", service, "-X", hex])
        }
        // `security -i` exits 0 even when a command fails, so read the item back.
        return readKeychain(service: service, account: account) == data
    }

    static func runSecurity(_ args: [String], input: Data? = nil) -> (status: Int32, output: Data) {
        let process = Process()
        process.executableURL = URL(fileURLWithPath: "/usr/bin/security")
        process.arguments = args
        let output = Pipe()
        process.standardOutput = output
        process.standardError = FileHandle.nullDevice
        let stdin = Pipe()
        if input != nil { process.standardInput = stdin }
        guard (try? process.run()) != nil else { return (-1, Data()) }
        if let input {
            stdin.fileHandleForWriting.write(input)
            try? stdin.fileHandleForWriting.close()
        }
        let data = output.fileHandleForReading.readDataToEndOfFile()
        process.waitUntilExit()
        return (process.terminationStatus, data)
    }
}
