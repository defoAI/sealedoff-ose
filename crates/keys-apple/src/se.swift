// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

// The Swift half of the key store: every call to the Secure Enclave and to Touch ID (SE-1, SE-2).
//
// A Secure Enclave key is a P-256 key whose private half never leaves the chip. What SealedOff stores of it is a blob
// that only this Mac's chip can use, so an ordinary file will do and no keychain is needed. A secret is wrapped with
// the public half alone: a new key pair is made for each wrap, both halves agree on a shared secret (ECDH), HKDF-SHA256
// turns that into an encryption key, and AES-GCM encrypts the secret with it. To unwrap, the chip repeats the agreement
// with the private half, after Touch ID if the key was made to ask for it.
//
// How it works:
// 1. `sose_create`, `sose_public` and `sose_needs_person` make a key, read its public half, and tell whom it asks for.
// 2. `sose_wrap` and `sose_unwrap` encrypt and decrypt a secret. Calls in a session share one authentication, until
//    `sose_end_session`.
// 3. `sose_records_key` computes the key that seals the engine's records.
// 4. The `sose_finger_` functions unwrap for one finger given now, with a dialog that can be taken down.
//
// A function that answers with bytes writes them to `out`, which has room for `len` bytes, and sets `len` to their
// number. It returns a number from `Code`.
//
// Where it fits:
// - `se.rs` calls everything here for the key store, and `finger.rs` the `sose_finger_` functions. The numbers in
//   `Code`, `Presence` and `Needs` are written in `se.rs` too, and must be changed in both.
// - `build.rs` compiles this file into a static library.

import CryptoKit
import Foundation
import LocalAuthentication

/// Ties a wrap's encryption key to this use. It never changes, or no existing wrap would open.
private let info = Data("sealedoff space key v1".utf8)

/// What a call returns (`mod code` in `se.rs`).
private enum Code {
    static let ok: Int32 = 0
    static let noEnclave: Int32 = -1
    /// The answer is longer than the caller's buffer.
    static let noRoom: Int32 = -2
    static let failed: Int32 = -3
    /// The bytes are too short to be a wrap.
    static let notAWrap: Int32 = -4
    /// The key did not open, and nobody cancelled. For a period key this means that the fingerprints have changed.
    static let refused: Int32 = -5
    static let cancelled: Int32 = -6
    /// Touch ID has failed too often, and the Mac wants its password first.
    static let lockedOut: Int32 = -7
    /// The key was made by another Mac's chip.
    static let anotherMacs: Int32 = -8
}

/// Whom a new key asks for (`enum Presence` in `se.rs`).
private enum Presence {
    /// Nobody. Only for tests.
    static let nobody: Int32 = 0
    /// Touch ID or the Mac's password.
    static let person: Int32 = 1
    /// Only Touch ID, with the fingerprints that are enrolled when the key is made (a period key or a finger's key).
    static let fingersNow: Int32 = 2
}

/// Whom a stored key asks for, as `sose_needs_person` answers (`mod needs` in `se.rs`).
private enum Needs {
    static let nobody: Int32 = 0
    static let person: Int32 = 1
    static let anotherMac: Int32 = 2
}

/// Copies `data` to the caller's buffer `out` and sets `len` to its length. Returns `noRoom` if it is longer than the
/// buffer.
private func copyOut(_ data: Data, _ out: UnsafeMutablePointer<UInt8>, _ len: UnsafeMutablePointer<Int>) -> Int32 {
    data.withUnsafeBytes { copyOut($0, out, len) }
}

/// Does the same for bytes that are not in a `Data`.
private func copyOut(_ bytes: UnsafeRawBufferPointer, _ out: UnsafeMutablePointer<UInt8>, _ len: UnsafeMutablePointer<Int>) -> Int32 {
    guard bytes.count <= len.pointee else { return Code.noRoom }
    UnsafeMutableRawBufferPointer(start: out, count: bytes.count).copyMemory(from: bytes)
    len.pointee = bytes.count
    return Code.ok
}

/// Makes a Secure Enclave key that asks for whom `presence` says, and returns its blob.
@_cdecl("sose_create")
public func sose_create(_ presence: Int32, _ out: UnsafeMutablePointer<UInt8>, _ len: UnsafeMutablePointer<Int>) -> Int32 {
    guard SecureEnclave.isAvailable else { return Code.noEnclave }
    do {
        let asks: SecAccessControlCreateFlags
        switch presence {
        case Presence.nobody: return copyOut(try SecureEnclave.P256.KeyAgreement.PrivateKey().dataRepresentation, out, len)
        case Presence.person: asks = .userPresence
        case Presence.fingersNow: asks = .biometryCurrentSet
        default: return Code.failed
        }
        // Without the access rule the key would open for anybody, so no key is made then.
        guard let access = SecAccessControlCreateWithFlags(nil, kSecAttrAccessibleWhenUnlockedThisDeviceOnly, [.privateKeyUsage, asks], nil) else { return Code.failed }
        return copyOut(try SecureEnclave.P256.KeyAgreement.PrivateKey(accessControl: access).dataRepresentation, out, len)
    } catch { return Code.failed }
}

/// Returns the public half (65 bytes, x9.63) of the stored key `blob`. Never shows a prompt.
@_cdecl("sose_public")
public func sose_public(_ blob: UnsafePointer<UInt8>, _ blobLen: Int, _ out: UnsafeMutablePointer<UInt8>, _ len: UnsafeMutablePointer<Int>) -> Int32 {
    do {
        let key = try SecureEnclave.P256.KeyAgreement.PrivateKey(dataRepresentation: Data(bytes: blob, count: blobLen))
        return copyOut(key.publicKey.x963Representation, out, len)
    } catch { return Code.failed }
}

/// Encrypts `secret` for the key whose public half is `pub`. The answer is the public half of the new key pair (65
/// bytes), then the AES-GCM box (nonce, ciphertext and tag).
///
/// The wrap itself does not say which Space it is for. The engine puts the Space's id in front of the key in `secret`
/// (`bind_key`), and checks it after unwrapping.
@_cdecl("sose_wrap")
public func sose_wrap(_ pub: UnsafePointer<UInt8>, _ pubLen: Int, _ secret: UnsafePointer<UInt8>, _ secretLen: Int,
                      _ out: UnsafeMutablePointer<UInt8>, _ len: UnsafeMutablePointer<Int>) -> Int32 {
    do {
        let recipient = try P256.KeyAgreement.PublicKey(x963Representation: Data(bytes: pub, count: pubLen))
        let eph = P256.KeyAgreement.PrivateKey()
        let shared = try eph.sharedSecretFromKeyAgreement(with: recipient)
        let kek = shared.hkdfDerivedSymmetricKey(using: SHA256.self, salt: eph.publicKey.x963Representation, sharedInfo: info, outputByteCount: 32)
        guard let sealed = try AES.GCM.seal(UnsafeRawBufferPointer(start: secret, count: secretLen), using: kek).combined else { return Code.failed }
        return copyOut(eph.publicKey.x963Representation + sealed, out, len)
    } catch { return Code.failed }
}

/// Returns the fixed point that the records' key is computed with. Nobody knows a private key for it: it comes from a
/// fixed text, by taking the first counter whose SHA-256 is the x coordinate of a point (with even y). It must never
/// change, because the records' key would change with it.
private func recordsPoint() -> P256.KeyAgreement.PublicKey? {
    for i in UInt8.min...UInt8.max {
        let x = SHA256.hash(data: Data("SealedOff records point v1".utf8) + [i])
        if let p = try? P256.KeyAgreement.PublicKey(compressedRepresentation: [2] + Data(x)) { return p }
    }
    return nil
}

/// Returns the 32-byte key that seals the engine's records, for the stored key `blob`. Asks the user as `sose_unwrap`
/// does.
///
/// The chip computes the key each time, as the agreement of its private half with `recordsPoint`. It is not stored as a
/// wrap, because anyone can make a wrap with the public half alone.
@_cdecl("sose_records_key")
public func sose_records_key(_ blob: UnsafePointer<UInt8>, _ blobLen: Int, _ reason: UnsafePointer<CChar>,
                             _ out: UnsafeMutablePointer<UInt8>, _ len: UnsafeMutablePointer<Int>) -> Int32 {
    guard let point = recordsPoint() else { return Code.failed }
    do {
        let context = LAContext()
        context.localizedReason = String(cString: reason)
        let key = try SecureEnclave.P256.KeyAgreement.PrivateKey(dataRepresentation: Data(bytes: blob, count: blobLen), authenticationContext: context)
        let shared = try key.sharedSecretFromKeyAgreement(with: point)
        let k = shared.hkdfDerivedSymmetricKey(using: SHA256.self, salt: key.publicKey.x963Representation, sharedInfo: Data("SealedOff records key v2".utf8), outputByteCount: 32)
        return k.withUnsafeBytes { copyOut($0, out, len) }
    } catch {
        // The chip failed, not the user's authentication: the key may be another Mac's. That is checked without a
        // prompt, so that no way in which a prompt ends can be taken for it.
        if (error as NSError).domain != LAErrorDomain && sose_needs_person(blob, blobLen) == Needs.anotherMac { return Code.anotherMacs }
        return refusal(error)
    }
}

/// Returns whom the stored key `blob` asks for, without ever showing a prompt.
///
/// The key is tried with prompts forbidden, and with a random password that no key was made with. A key that needs
/// nobody works. A key that wants a password of its own fails because of the password, and counts as one that does not
/// need the user. Only a key that needs the user answers that it may not ask: `Needs.person`. If the chip can't use the
/// key at all, another Mac's chip made it: `Needs.anotherMac`.
@_cdecl("sose_needs_person")
public func sose_needs_person(_ blob: UnsafePointer<UInt8>, _ blobLen: Int) -> Int32 {
    guard let point = recordsPoint() else { return Needs.nobody }
    let context = LAContext()
    context.interactionNotAllowed = true
    guard context.setCredential(Data(UUID().uuidString.utf8), type: .applicationPassword) else { return Needs.nobody }
    do {
        let key = try SecureEnclave.P256.KeyAgreement.PrivateKey(dataRepresentation: Data(bytes: blob, count: blobLen), authenticationContext: context)
        _ = try key.sharedSecretFromKeyAgreement(with: point)
        return Needs.nobody
    } catch {
        let e = error as NSError
        guard e.domain == LAErrorDomain else { return Needs.anotherMac }
        return e.code == LAError.Code.notInteractive.rawValue ? Needs.person : Needs.nobody
    }
}

// The session for Spaces that open "with SealedOff": one authentication serves every unwrap until the session ends. The
// lock guards the context, which is nil when there is no session.
private let sessionLock = NSLock()
private var sessionContext: LAContext? = nil

/// Returns the context to authenticate with: the session's, made at its first use, or a new one.
private func context(session: Bool) -> LAContext {
    guard session else { return LAContext() }
    sessionLock.lock()
    defer { sessionLock.unlock() }
    if let c = sessionContext { return c }
    let c = LAContext()
    sessionContext = c
    return c
}

/// Ends the session, once every Space is locked. The next unwrap in a session asks again.
@_cdecl("sose_end_session")
public func sose_end_session() {
    sessionLock.lock()
    sessionContext?.invalidate()
    sessionContext = nil
    sessionLock.unlock()
}

/// Returns 1 if this Mac has Touch ID with a finger enrolled, and 0 otherwise.
@_cdecl("sose_biometry")
public func sose_biometry() -> Int32 {
    var error: NSError? = nil
    return LAContext().canEvaluatePolicy(.deviceOwnerAuthenticationWithBiometrics, error: &error) ? 1 : 0
}

/// Decrypts `wrapped`, which `sose_wrap` made and which is longer than 65 bytes, with the stored key `blob`. `context`
/// asks the user, with the sentence `reason`. The secret is written to `out`, and the copy made here is wiped.
private func unwrap(_ wrapped: Data, _ blob: Data, _ context: LAContext, _ reason: UnsafePointer<CChar>,
                    _ out: UnsafeMutablePointer<UInt8>, _ len: UnsafeMutablePointer<Int>) throws -> Int32 {
    context.localizedReason = String(cString: reason)
    let key = try SecureEnclave.P256.KeyAgreement.PrivateKey(dataRepresentation: blob, authenticationContext: context)
    // Repeat the key agreement of `sose_wrap`, with the public half in front of the box.
    let ephPub = try P256.KeyAgreement.PublicKey(x963Representation: wrapped.prefix(65))
    let shared = try key.sharedSecretFromKeyAgreement(with: ephPub)
    let kek = shared.hkdfDerivedSymmetricKey(using: SHA256.self, salt: ephPub.x963Representation, sharedInfo: info, outputByteCount: 32)
    var opened = try AES.GCM.open(AES.GCM.SealedBox(combined: wrapped.dropFirst(65)), using: kek)
    defer { opened.resetBytes(in: 0..<opened.count) }
    return copyOut(opened, out, len)
}

/// Decrypts `wrapped` with the stored key `blob`. `reason` is the sentence in the Touch ID prompt. If `session` is not
/// 0, the session's authentication is used.
@_cdecl("sose_unwrap")
public func sose_unwrap(_ blob: UnsafePointer<UInt8>, _ blobLen: Int, _ reason: UnsafePointer<CChar>,
                        _ session: Int32,
                        _ wrapped: UnsafePointer<UInt8>, _ wrappedLen: Int,
                        _ out: UnsafeMutablePointer<UInt8>, _ len: UnsafeMutablePointer<Int>) -> Int32 {
    guard wrappedLen > 65 else { return Code.notAWrap }
    do {
        let key = Data(bytes: blob, count: blobLen)
        return try unwrap(Data(bytes: wrapped, count: wrappedLen), key, context(session: session != 0), reason, out, len)
    } catch { return refusal(error) }
}

/// Returns the `Code` for a failed authentication or a key that did not open.
private func refusal(_ error: Error) -> Int32 {
    let e = error as NSError
    guard e.domain == LAErrorDomain else { return Code.refused }
    switch LAError.Code(rawValue: e.code) {
    case .userCancel, .appCancel, .systemCancel, .userFallback: return Code.cancelled
    case .biometryLockout: return Code.lockedOut
    default: return Code.refused
    }
}

// The requests for one finger, by number. Each has a context of its own, so that nothing of it is kept, and its dialog
// can be taken down when the assistant has gone, the Mac locks or the time runs out. `asked` holds the requests that
// have been used. The lock guards all of it.
private let fingersLock = NSLock()
private var fingers: [UInt64: LAContext] = [:]
private var nextFinger: UInt64 = 1
private var asked: Set<UInt64> = []

/// Makes a request, which shows nothing yet, and returns its number. Its dialog offers no password, and a finger that
/// was given just before does not count.
@_cdecl("sose_finger_new")
public func sose_finger_new() -> UInt64 {
    fingersLock.lock()
    defer { fingersLock.unlock() }
    let id = nextFinger
    nextFinger += 1
    let c = LAContext()
    c.localizedFallbackTitle = ""
    c.touchIDAuthenticationAllowableReuseDuration = 0
    fingers[id] = c
    return id
}

/// Takes the request `id` down, whether it is shown or not. It is refused from then on.
@_cdecl("sose_finger_end")
public func sose_finger_end(_ id: UInt64) {
    fingersLock.lock()
    let c = fingers.removeValue(forKey: id)
    if c != nil { asked.remove(id) }
    fingersLock.unlock()
    c?.invalidate()
}

/// Decrypts `wrapped` with the key `blob` for the request `id`, which can be used once. The key opens only for a finger
/// that was enrolled when it was made.
@_cdecl("sose_finger_unwrap")
public func sose_finger_unwrap(_ id: UInt64, _ blob: UnsafePointer<UInt8>, _ blobLen: Int, _ reason: UnsafePointer<CChar>,
                               _ wrapped: UnsafePointer<UInt8>, _ wrappedLen: Int,
                               _ out: UnsafeMutablePointer<UInt8>, _ len: UnsafeMutablePointer<Int>) -> Int32 {
    guard wrappedLen > 65 else { return Code.notAWrap }
    fingersLock.lock()
    // A context that has been answered once would open again without asking, so a second use is refused.
    let held = asked.insert(id).inserted ? fingers[id] : nil
    fingersLock.unlock()
    guard let context = held else { return Code.cancelled }
    defer { sose_finger_end(id) }
    do {
        let key = Data(bytes: blob, count: blobLen)
        return try unwrap(Data(bytes: wrapped, count: wrappedLen), key, context, reason, out, len)
    } catch { return refusal(error) }
}

// MARK: - A text outside the state folder

/// Describes the item for `account` in the keychain that macOS guards by a program's signature. Only a program with the
/// engine's own right reaches it, whoever the user is.
private func outsideItem(_ account: UnsafePointer<CChar>) -> [CFString: Any] {
    [kSecClass: kSecClassGenericPassword, kSecUseDataProtectionKeychain: true,
     kSecAttrService: "SealedOff records", kSecAttrAccount: String(cString: account)]
}

/// Returns 1 if this build was signed with a right to that keychain, and 0 otherwise. Reading can't tell: without the
/// right macOS says that there is no such item. So this tries to change one that never exists.
@_cdecl("sose_outside_right")
public func sose_outside_right() -> Int32 {
    let status = SecItemUpdate(outsideItem("no such item") as CFDictionary, [kSecAttrComment: ""] as CFDictionary)
    return status == errSecMissingEntitlement ? 0 : 1
}

/// Reads the text kept for `account`. The answer is empty if there is none.
@_cdecl("sose_outside_read")
public func sose_outside_read(_ account: UnsafePointer<CChar>, _ out: UnsafeMutablePointer<UInt8>, _ len: UnsafeMutablePointer<Int>) -> Int32 {
    var query = outsideItem(account)
    query[kSecReturnData] = true
    var found: CFTypeRef?
    let status = SecItemCopyMatching(query as CFDictionary, &found)
    if status == errSecItemNotFound { return copyOut(Data(), out, len) }
    guard status == errSecSuccess, let data = found as? Data else { return Code.failed }
    return copyOut(data, out, len)
}

/// Replaces the text kept for `account` with the `count` bytes at `text`. It stays on this Mac and is in no backup.
@_cdecl("sose_outside_write")
public func sose_outside_write(_ account: UnsafePointer<CChar>, _ text: UnsafePointer<UInt8>, _ count: Int) -> Int32 {
    let query = outsideItem(account)
    let value: [CFString: Any] = [kSecValueData: Data(bytes: text, count: count),
                                  kSecAttrAccessible: kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly]
    var status = SecItemUpdate(query as CFDictionary, value as CFDictionary)
    if status == errSecItemNotFound {
        status = SecItemAdd(query.merging(value) { $1 } as CFDictionary, nil)
    }
    return status == errSecSuccess ? Code.ok : Code.failed
}
