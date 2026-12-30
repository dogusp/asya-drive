// What the system is shown of a file or folder.

import CryptoKit
import FileProvider
import Foundation
import UniformTypeIdentifiers

/// The name the daemon has for an item of the system's.
func name(of id: NSFileProviderItemIdentifier) -> String {
    id == .rootContainer ? "root" : id.rawValue
}

private func identifier(_ name: String) -> NSFileProviderItemIdentifier {
    name == "root" ? .rootContainer : NSFileProviderItemIdentifier(name)
}

/// Fields that the daemon keeps. Every other one is said to be still pending, so that the system keeps what is on the
/// disk: tags, colours, the times a file was made and opened, whether it can be run.
let keptFields: NSFileProviderItemFields = [.contents, .filename, .parentItemIdentifier]

final class Item: NSObject, NSFileProviderItem {
    private let facts: ItemFacts

    init(_ facts: ItemFacts) {
        self.facts = facts
    }

    var itemIdentifier: NSFileProviderItemIdentifier { identifier(facts.id) }

    var parentItemIdentifier: NSFileProviderItemIdentifier { identifier(facts.parent) }

    var filename: String { facts.name.isEmpty ? "Asya Drive" : facts.name }

    var contentType: UTType {
        let ending = (facts.name as NSString).pathExtension
        if facts.folder {
            // A folder that programs show as one thing, such as a document of Pages.
            let package = ending.isEmpty ? nil : UTType(filenameExtension: ending, conformingTo: .package)
            return package.flatMap { $0.isDynamic ? nil : $0 } ?? .folder
        }
        return (ending.isEmpty ? nil : UTType(filenameExtension: ending, conformingTo: .data)) ?? .data
    }

    var capabilities: NSFileProviderItemCapabilities {
        if itemIdentifier == .rootContainer {
            return [.allowsReading, .allowsWriting]
        }
        return [
            .allowsReading, .allowsWriting, .allowsReparenting, .allowsRenaming, .allowsTrashing,
            .allowsDeleting,
        ]
    }

    /// "Always keep on this computer". What is below a folder follows it.
    var contentPolicy: NSFileProviderContentPolicy {
        facts.kept ? .downloadEagerlyAndKeepDownloaded : .inherited
    }

    var documentSize: NSNumber? { facts.folder ? nil : NSNumber(value: facts.size) }

    var contentModificationDate: Date? { facts.folder ? nil : facts.modified.date }

    var itemVersion: NSFileProviderItemVersion {
        // An identifier of its own for each combination; a version has at most 128 bytes.
        let about = [facts.parent, facts.name, facts.kept ? "1" : "0"].joined(separator: "/")
        return NSFileProviderItemVersion(
            contentVersion: Data(facts.version.utf8),
            metadataVersion: Data(SHA256.hash(data: Data(about.utf8))))
    }
}

/// What the system is told instead of a refusal. What each does is in the comment of `Refusal` in `message.rs`. `parent` is
/// the folder that something was to be put into.
func error(
    for why: Refusal, item: ItemFacts?, id: NSFileProviderItemIdentifier?,
    parent: NSFileProviderItemIdentifier? = nil
) -> NSError {
    func provider(_ code: NSFileProviderError.Code) -> NSError {
        NSError(domain: NSFileProviderErrorDomain, code: code.rawValue)
    }
    func cocoa(_ code: Int) -> NSError {
        NSError(domain: NSCocoaErrorDomain, code: code)
    }
    switch why {
    case .noSuchItem:
        guard let id else { return cocoa(NSXPCConnectionReplyInvalid) }
        return NSError.fileProviderErrorForNonExistentItem(withIdentifier: id)
    case .noSuchFolder:
        guard let parent else { return cocoa(NSXPCConnectionReplyInvalid) }
        return NSError.fileProviderErrorForNonExistentItem(withIdentifier: parent)
    case .taken:
        guard let item else { return cocoa(NSXPCConnectionReplyInvalid) }
        return NSError.fileProviderErrorForCollision(with: Item(item))
    case .notDeleted:
        guard let item else { return provider(.deletionRejected) }
        return NSError.fileProviderErrorForRejectedDeletion(of: Item(item))
    case .holdsOthers:
        let rejected =
            item.map { NSError.fileProviderErrorForRejectedDeletion(of: Item($0)) as NSError }
            ?? provider(.deletionRejected)
        var about = rejected.userInfo
        about[NSLocalizedDescriptionKey] = "This folder holds a link or a special file that only this computer has."
        about[NSLocalizedRecoverySuggestionErrorKey] =
            "Asya Drive does not sync such files, so it brings the folder back. Move them out of it first."
        return NSError(domain: rejected.domain, code: rejected.code, userInfo: about)
    case .notEmpty: return provider(.directoryNotEmpty)
    case .cannotSync: return provider(.cannotSynchronize)
    case .leftOut: return provider(.excludedFromSync)
    case .offline: return provider(.serverUnreachable)
    case .notAllowed: return cocoa(NSFileReadNoPermissionError)
    case .noRoom: return cocoa(NSFileWriteOutOfSpaceError)
    case .stopped: return cocoa(NSUserCancelledError)
    case .later: return cocoa(NSXPCConnectionReplyInvalid)
    }
}
