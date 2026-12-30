// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

// Signs the manifest of a Space image with a release key.
//
// `sealedoff-image sign` does the same in development. For a release this script is used instead, because it needs
// nothing but Apple's own CryptoKit: no code of a dependency runs where the release key is.
//
//   swift scripts/sign-image.swift <folder with image.key and image.pub> <image folder>
//
// How it works:
// 1. The manifest is read, and every file it lists is hashed again. If one has changed, nothing is signed.
// 2. The manifest is written as JSON without spaces and with an empty signature. These bytes are signed.
// 3. The signature is checked with the public key, and written into the manifest.
//
// Where it fits:
// - Called by scripts/sign-engine.sh.
// - The bytes that are signed have to be the same as in `signed_bytes` in crates/image/src/lib.rs.
import CryptoKit
import Foundation

/// The manifest of an image: its name, its version, and the files with their hashes. An old signature is not read.
struct Manifest: Decodable {
    struct File: Decodable { let name: String, sha256: String, size: UInt64 }
    let image: String, version: String, files: [File]
}

/// Prints why nothing was signed, and ends the script.
func stop(_ why: String) -> Never {
    FileHandle.standardError.write(Data("sign-image: \(why)\n".utf8))
    exit(1)
}

/// Returns the 32 bytes of a key from a file that holds them in base64. Both halves of the key are kept like that.
func secret(_ path: String) -> Data {
    guard let text = try? String(contentsOfFile: path, encoding: .utf8),
          let bytes = Data(base64Encoded: text.trimmingCharacters(in: .whitespacesAndNewlines)), bytes.count == 32
    else { stop("\(path) is not a key") }
    return bytes
}

/// Returns the SHA-256 and the size of a file, which is read in pieces of 4 MB.
func digest(_ path: String) -> (hex: String, size: UInt64) {
    guard let file = FileHandle(forReadingAtPath: path) else { stop("\(path) is missing") }
    var hash = SHA256(), size: UInt64 = 0
    do {
        while try autoreleasepool(invoking: {
            guard let block = try file.read(upToCount: 4 << 20), !block.isEmpty else { return false }
            hash.update(data: block)
            size += UInt64(block.count)
            return true
        }) {}
    } catch { stop("\(path): \(error.localizedDescription)") }
    return (hash.finalize().map { String(format: "%02x", $0) }.joined(), size)
}

let args = CommandLine.arguments.dropFirst().map { $0 }
guard args.count == 2 else { stop("usage: swift scripts/sign-image.swift <keys folder> <image folder>") }
let (keys, image) = (args[0], args[1])
let at = "\(image)/manifest.json"
guard let data = FileManager.default.contents(atPath: at),
      let manifest = try? JSONDecoder().decode(Manifest.self, from: data), !manifest.files.isEmpty
else { stop("\(at) is not a manifest") }

/// These names go into the JSON below without being escaped, so they may only have letters, digits, dots, dashes and
/// underscores.
let plain = try! NSRegularExpression(pattern: "^[A-Za-z0-9][A-Za-z0-9._-]*$")
for word in [manifest.image, manifest.version] + manifest.files.map(\.name)
where plain.firstMatch(in: word, range: NSRange(word.startIndex..., in: word)) == nil {
    stop("\(at) has a name that is not plain: \(word.debugDescription)")
}
// Every file has to be the one that the manifest lists.
for file in manifest.files {
    let found = digest("\(image)/\(file.name)")
    guard found == (file.sha256, file.size) else { stop("\(file.name) is not the file the manifest lists") }
}

/// Each file of the manifest as JSON.
let files = manifest.files.map { #"{"name":"\#($0.name)","sha256":"\#($0.sha256)","size":\#($0.size)}"# }
/// Returns the manifest as JSON with this signature, field by field in the order in which crates/image writes it.
func json(_ signature: String) -> String {
    #"{"image":"\#(manifest.image)","version":"\#(manifest.version)","files":["# + files.joined(separator: ",")
        + #"],"signature":"\#(signature)"}"#
}
// Sign the manifest, and make sure that the app will accept the signature before it is written.
do {
    let key = try Curve25519.Signing.PrivateKey(rawRepresentation: secret("\(keys)/image.key"))
    let trusted = try Curve25519.Signing.PublicKey(rawRepresentation: secret("\(keys)/image.pub"))
    let signature = try key.signature(for: Data(json("").utf8))
    guard trusted.isValidSignature(signature, for: Data(json("").utf8)) else {
        stop("\(keys)/image.key is not the key of image.pub")
    }
    try Data(json(signature.base64EncodedString()).utf8).write(to: URL(fileURLWithPath: at))
} catch { stop(error.localizedDescription) }
print("sign-image: \(manifest.image) \(manifest.version), \(files.count) files")
