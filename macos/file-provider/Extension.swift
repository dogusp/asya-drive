// Asya Drive's File Provider: it passes on what macOS asks and what programs do, and decides nothing. All of that is in
// the daemon (`crates/file-provider`). Nothing is kept here, no file and no secret; only whether the daemon still has to hear
// that macOS went through everything.

import FileProvider
import Foundation
import UniformTypeIdentifiers

/// Programs that read files to look at them, not for their user: they get no content that is not here. macOS compares the
/// name of the program's file.
private let lookers = [
    "mds", "mds_stores", "mdworker", "mdworker_shared", "mdbulkimport", "corespotlightd",
    "QuickLookUIService", "quicklookd", "ThumbnailsAgent", "com.apple.quicklook.ThumbnailsAgent",
    "QuickLookSatellite", "photoanalysisd", "mediaanalysisd", "backupd",
    // Backup programs, as in `crates/vfs/src/callers.rs`.
    "attic", "borg", "borgmatic", "bup", "duplicity", "kopia", "rclone", "restic", "rsnapshot", "rustic", "tarsnap",
]

@objc(AsyaDriveFileProviderExtension)
final class Extension: NSObject, NSFileProviderReplicatedExtension, NSFileProviderServicing,
    NSFileProviderThumbnailing
{
    private let domain: NSFileProviderDomain
    private let link = Link()

    required init(domain: NSFileProviderDomain) {
        self.domain = domain
        super.init()
        UserDefaults.standard.set(lookers, forKey: "NSFileProviderExtensionNonMaterializingProcessNames")
        deleteOldCopies()
        link.onReady = { [weak self] in self?.catchUp() }
        link.call()
    }

    func invalidate() {
        link.close()
    }

    private var manager: NSFileProviderManager? { NSFileProviderManager(for: domain) }

    /// Copies that an extension which ended did not hand over any more.
    private func deleteOldCopies() {
        guard let folder = try? manager?.temporaryDirectoryURL(),
            let names = try? FileManager.default.contentsOfDirectory(atPath: folder.path)
        else { return }
        for name in names where name.hasPrefix(copyPrefix) && !name.hasPrefix(ownCopyPrefix) {
            try? FileManager.default.removeItem(at: folder.appendingPathComponent(name))
        }
    }

    /// Asks the daemon for something that has one answer. `done` is called once: with that, or when macOS gives the question
    /// up.
    private func ask(
        _ ask: Ask, file: FileHandle? = nil, done: @escaping (Tell) -> Void
    ) -> Progress {
        let progress = Progress(totalUnitCount: 1)
        let once = Once()
        let link = link
        let n = link.ask(ask, file: file) { tell, _ in
            if case .progress = tell { return }
            once.run { done(tell) }
        }
        progress.cancellationHandler = {
            once.run {
                link.forget(n)
                done(.refused(.stopped, nil))
            }
        }
        return progress
    }

    // What is there.

    func item(
        for identifier: NSFileProviderItemIdentifier, request _: NSFileProviderRequest,
        completionHandler: @escaping (NSFileProviderItem?, Error?) -> Void
    ) -> Progress {
        if identifier == .workingSet || identifier == .trashContainer {
            completionHandler(nil, NSError.fileProviderErrorForNonExistentItem(withIdentifier: identifier))
            return Progress()
        }
        return ask(.item(id: name(of: identifier))) { tell in
            switch tell {
            case let .item(facts, _): completionHandler(Item(facts), nil)
            case let .refused(why, item): completionHandler(nil, error(for: why, item: item, id: identifier))
            default: completionHandler(nil, error(for: .later, item: nil, id: nil))
            }
        }
    }

    func enumerator(
        for container: NSFileProviderItemIdentifier, request _: NSFileProviderRequest
    ) throws -> NSFileProviderEnumerator {
        if container == .trashContainer {
            // What is deleted goes to the user's own Trash.
            throw NSError(domain: NSCocoaErrorDomain, code: NSFeatureUnsupportedError)
        }
        return Enumerator(link, container)
    }

    // Contents.

    func fetchContents(
        for identifier: NSFileProviderItemIdentifier, version _: NSFileProviderItemVersion?,
        request: NSFileProviderRequest,
        completionHandler: @escaping (URL?, NSFileProviderItem?, Error?) -> Void
    ) -> Progress {
        let progress = Progress(totalUnitCount: 100)
        let once = Once()
        let link = link
        let manager = manager
        let number = Number()
        let ask = Ask.fetch(id: name(of: identifier), finder: request.isFileViewerRequest)
        let n = link.ask(ask) { tell, file in
            switch tell {
            case let .progress(written, size):
                progress.totalUnitCount = Int64(clamping: max(size, 1))
                // The last step is the copy below.
                progress.completedUnitCount = Int64(clamping: min(written, max(size, 1) - 1))
            case let .content(facts):
                guard let file, let folder = try? manager?.temporaryDirectoryURL(),
                    let copy = copyOf(file, size: facts.size, in: folder)
                else {
                    link.say(.finished(fetch: number.value, copied: false))
                    once.run { completionHandler(nil, nil, error(for: .later, item: nil, id: nil)) }
                    return
                }
                var isTaken = false
                once.run {
                    completionHandler(copy, Item(facts), nil)
                    isTaken = true
                }
                if !isTaken {
                    try? FileManager.default.removeItem(at: copy)
                }
                link.say(.finished(fetch: number.value, copied: isTaken))
            case let .refused(why, item):
                once.run { completionHandler(nil, nil, error(for: why, item: item, id: identifier)) }
            default:
                once.run { completionHandler(nil, nil, error(for: .later, item: nil, id: nil)) }
            }
        }
        number.value = n
        progress.cancellationHandler = {
            once.run {
                link.forget(n)
                link.say(.finished(fetch: n, copied: false))
                completionHandler(nil, nil, error(for: .stopped, item: nil, id: nil))
            }
        }
        return progress
    }

    /// No pictures of files that are not here: making one would download the file.
    func fetchThumbnails(
        for identifiers: [NSFileProviderItemIdentifier], requestedSize _: CGSize,
        perThumbnailCompletionHandler: @escaping (NSFileProviderItemIdentifier, Data?, Error?) -> Void,
        completionHandler: @escaping (Error?) -> Void
    ) -> Progress {
        for identifier in identifiers {
            perThumbnailCompletionHandler(identifier, nil, nil)
        }
        completionHandler(nil)
        return Progress()
    }

    // What programs did.

    typealias Changed = (NSFileProviderItem?, NSFileProviderItemFields, Bool, Error?) -> Void

    /// Passes the answer to something that was made or changed on.
    private func answer(
        _ fields: NSFileProviderItemFields, _ id: NSFileProviderItemIdentifier?,
        in parent: NSFileProviderItemIdentifier, _ done: @escaping Changed
    ) -> (Tell) -> Void {
        { tell in
            switch tell {
            case let .item(facts, fetch): done(Item(facts), fields.subtracting(keptFields), fetch, nil)
            // Nothing here knows it, and it has no content: only for what `mayExist`.
            case .done: done(nil, [], false, nil)
            case let .refused(why, item):
                done(nil, [], false, error(for: why, item: item, id: id, parent: parent))
            default: done(nil, [], false, error(for: .later, item: nil, id: nil))
            }
        }
    }

    func createItem(
        basedOn template: NSFileProviderItem, fields: NSFileProviderItemFields, contents url: URL?,
        options: NSFileProviderCreateItemOptions, request _: NSFileProviderRequest,
        completionHandler: @escaping Changed
    ) -> Progress {
        let type = template.contentType ?? .data
        let kind: New.Kind =
            type.conforms(to: .symbolicLink) ? .other : type.conforms(to: .directory) ? .folder : .file
        var file: FileHandle?
        if kind == .file, let url {
            do {
                file = try FileHandle(forReadingFrom: url)
            } catch {
                completionHandler(nil, [], false, error)
                return Progress()
            }
        }
        let new = New(
            parent: name(of: template.parentItemIdentifier), name: template.filename, kind: kind,
            modified: (template.contentModificationDate ?? nil).map(Time.init), contents: file != nil,
            empty: kind == .file && url == nil && (template.documentSize ?? nil)?.uint64Value == 0)
        return ask(
            .create(new: new, mayExist: options.contains(.mayAlreadyExist)), file: file,
            done: answer(fields, nil, in: template.parentItemIdentifier, completionHandler))
    }

    func modifyItem(
        _ item: NSFileProviderItem, baseVersion version: NSFileProviderItemVersion,
        changedFields: NSFileProviderItemFields, contents url: URL?,
        options _: NSFileProviderModifyItemOptions, request _: NSFileProviderRequest,
        completionHandler: @escaping Changed
    ) -> Progress {
        var file: FileHandle?
        if changedFields.contains(.contents), let url {
            do {
                file = try FileHandle(forReadingFrom: url)
            } catch {
                completionHandler(nil, [], false, error)
                return Progress()
            }
        }
        let ask = Ask.modify(
            id: name(of: item.itemIdentifier),
            base: String(decoding: version.contentVersion, as: UTF8.self),
            name: changedFields.contains(.filename) ? item.filename : nil,
            parent: changedFields.contains(.parentItemIdentifier) ? name(of: item.parentItemIdentifier) : nil,
            modified: file == nil ? nil : (item.contentModificationDate ?? nil).map(Time.init),
            // Said also when it did not come along: the daemon must not take the edit for done.
            contents: changedFields.contains(.contents))
        return self.ask(
            ask, file: file,
            done: answer(changedFields, item.itemIdentifier, in: item.parentItemIdentifier, completionHandler))
    }

    func deleteItem(
        identifier: NSFileProviderItemIdentifier, baseVersion version: NSFileProviderItemVersion,
        options: NSFileProviderDeleteItemOptions, request _: NSFileProviderRequest,
        completionHandler: @escaping (Error?) -> Void
    ) -> Progress {
        let ask = Ask.delete(
            id: name(of: identifier), base: String(decoding: version.contentVersion, as: UTF8.self),
            recursive: options.contains(.recursive))
        return self.ask(ask) { tell in
            switch tell {
            case .done: completionHandler(nil)
            case let .refused(why, item): completionHandler(error(for: why, item: item, id: identifier))
            default: completionHandler(error(for: .later, item: nil, id: nil))
            }
        }
    }

    // What macOS has the content of.

    func materializedItemsDidChange(completionHandler: @escaping () -> Void) {
        tellWhatIsHere(completionHandler)
    }

    /// macOS went through all it has. The daemon takes no list of downloaded files for whole before it hears of that, so it is
    /// told again when it is not there now.
    func importDidFinish(completionHandler: @escaping () -> Void) {
        owesImported = true
        tellImported()
        completionHandler()
    }

    private var owesImported: Bool {
        get { UserDefaults.standard.bool(forKey: "imported-" + domain.identifier.rawValue) }
        set { UserDefaults.standard.set(newValue, forKey: "imported-" + domain.identifier.rawValue) }
    }

    private func tellImported() {
        link.ask(.imported) { [weak self] tell, _ in
            guard let self, case .done = tell else { return }
            self.owesImported = false
            self.tellWhatIsHere {}
        }
    }

    /// Tells a daemon that has just come what it may have missed.
    private func catchUp() {
        if owesImported {
            tellImported()
        } else {
            tellWhatIsHere {}
        }
    }

    private func tellWhatIsHere(_ done: @escaping () -> Void) {
        guard let manager else {
            done()
            return
        }
        Materialized(link, manager.enumeratorForMaterializedItems(), done: done).start()
    }

    // The way in for the daemon.

    func supportedServiceSources(
        for _: NSFileProviderItemIdentifier,
        completionHandler: @escaping ([NSFileProviderServiceSource]?, Error?) -> Void
    ) -> Progress {
        completionHandler([link], nil)
        return Progress()
    }
}

/// Runs what comes first, and nothing after it.
private final class Once {
    private let lock = NSLock()
    private var isDone = false

    func run(_ work: () -> Void) {
        lock.lock()
        let isFirst = !isDone
        isDone = true
        lock.unlock()
        if isFirst {
            work()
        }
    }
}

/// The number of a question, which its answer needs and may have before the question's caller.
private final class Number {
    private let known = NSCondition()
    private var number: UInt64?

    var value: UInt64 {
        get {
            known.lock()
            defer { known.unlock() }
            while number == nil {
                known.wait()
            }
            return number ?? 0
        }
        set {
            known.lock()
            number = newValue
            known.broadcast()
            known.unlock()
        }
    }
}

/// How the names of our copies begin: with the process that made them.
private let copyPrefix = "asya-drive-"
private let ownCopyPrefix = "\(copyPrefix)\(getpid())-"

/// A copy of the open `file` in `folder`, on the same disk; a clone where the disk can. `nil` when it is not whole.
private func copyOf(_ file: FileHandle, size: UInt64, in folder: URL) -> URL? {
    let copy = folder.appendingPathComponent(ownCopyPrefix + UUID().uuidString)
    let from = file.fileDescriptor
    if fclonefileat(from, AT_FDCWD, copy.path, 0) != 0 {
        let to = open(copy.path, O_WRONLY | O_CREAT | O_EXCL | O_CLOEXEC, 0o600)
        guard to >= 0 else { return nil }
        defer { close(to) }
        guard fcopyfile(from, to, nil, copyfile_flags_t(COPYFILE_DATA)) == 0 else {
            try? FileManager.default.removeItem(at: copy)
            return nil
        }
    }
    // What we know about the file on our side is not a part of it.
    for name in ["user.asya-drive.online-only", "user.asya-drive.came-from"] {
        removexattr(copy.path, name, XATTR_NOFOLLOW)
    }
    var info = stat()
    guard lstat(copy.path, &info) == 0, UInt64(info.st_size) == size else {
        try? FileManager.default.removeItem(at: copy)
        return nil
    }
    return copy
}
