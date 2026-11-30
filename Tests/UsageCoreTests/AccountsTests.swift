import Foundation
import XCTest
@testable import UsageCore

final class AccountsTests: XCTestCase {
    let claudeJSON = Data(#"{"numStartups": 3, "oauthAccount": {"emailAddress": "a@x.com", "accountUuid": "1"}}"#.utf8)

    func testReadsActiveEmail() {
        XCTAssertEqual(email(ofOauthAccount: oauthAccount(fromClaudeJSON: claudeJSON)), "a@x.com")
        XCTAssertNil(oauthAccount(fromClaudeJSON: Data("{}".utf8)))
    }

    func testReplacesOnlyOauthAccount() throws {
        let updated = try replacingOauthAccount(["emailAddress": "b@x.com"], inClaudeJSON: claudeJSON)
        let root = try XCTUnwrap(JSONSerialization.jsonObject(with: updated) as? [String: Any])
        XCTAssertEqual(root["numStartups"] as? Int, 3)
        XCTAssertEqual(email(ofOauthAccount: root["oauthAccount"] as? [String: Any]), "b@x.com")
        XCTAssertThrowsError(try replacingOauthAccount([:], inClaudeJSON: Data("[]".utf8)))
    }

    func testKeychainOutputAsTextOrHex() {
        let json = Data(#"{"a":"b"}"#.utf8)
        XCTAssertEqual(keychainData(fromOutput: Data(#"{"a":"b"}"#.utf8) + Data("\n".utf8)), json)
        XCTAssertEqual(keychainData(fromOutput: Data((hexString(json) + "\n").utf8)), json)
        XCTAssertEqual(hexString(Data([0x00, 0xab])), "00ab")
    }

    func testSavedAccountRoundTrip() throws {
        let saved = SavedAccount(credentials: Data(#"{"claudeAiOauth":{"accessToken":"t"}}"#.utf8),
                                 oauthAccount: ["emailAddress": "a@x.com"])
        let decoded = try XCTUnwrap(SavedAccount.decode(try saved.encoded()))
        XCTAssertEqual(decoded.email, "a@x.com")
        XCTAssertEqual(accessToken(fromCredentials: decoded.credentials), "t")
        XCTAssertNil(SavedAccount.decode(Data("{}".utf8)))
    }
}
