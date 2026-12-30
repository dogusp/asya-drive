// What is in a folder, and what changed.

import FileProvider
import Foundation

final class Enumerator: NSObject, NSFileProviderEnumerator {
    private let link: Link
    private let container: NSFileProviderItemIdentifier

    init(_ link: Link, _ container: NSFileProviderItemIdentifier) {
        self.link = link
        self.container = container
    }

    func invalidate() {}

    func enumerateItems(for observer: NSFileProviderEnumerationObserver, startingAt page: NSFileProviderPage) {
        guard container != .workingSet else {
            // Whatever is known already was listed in its folder; what changes comes as a change.
            observer.finishEnumerating(upTo: nil)
            return
        }
        let first =
            page.rawValue == NSFileProviderPage.initialPageSortedByName as Data
            || page.rawValue == NSFileProviderPage.initialPageSortedByDate as Data
        let from = first ? nil : String(decoding: page.rawValue, as: UTF8.self)
        let container = container
        link.ask(.list(folder: name(of: container), page: from)) { tell, _ in
            switch tell {
            case let .page(items, next):
                observer.didEnumerate(items.map(Item.init))
                observer.finishEnumerating(upTo: next.map { NSFileProviderPage(Data($0.utf8)) })
            case let .refused(why, item):
                observer.finishEnumeratingWithError(error(for: why, item: item, id: container))
            default:
                observer.finishEnumeratingWithError(error(for: .later, item: nil, id: nil))
            }
        }
    }

    func currentSyncAnchor(completionHandler: @escaping (NSFileProviderSyncAnchor?) -> Void) {
        guard container == .workingSet else {
            completionHandler(nil)
            return
        }
        link.ask(.anchor) { tell, _ in
            if case let .anchor(anchor) = tell {
                completionHandler(NSFileProviderSyncAnchor(Data(anchor.utf8)))
            } else {
                completionHandler(nil)
            }
        }
    }

    func enumerateChanges(for observer: NSFileProviderChangeObserver, from anchor: NSFileProviderSyncAnchor) {
        link.ask(.changes(anchor: String(decoding: anchor.rawValue, as: UTF8.self))) { tell, _ in
            switch tell {
            case let .changes(updated, deleted, anchor, more):
                observer.didUpdate(updated.map(Item.init))
                observer.didDeleteItems(withIdentifiers: deleted.map { NSFileProviderItemIdentifier($0) })
                observer.finishEnumeratingChanges(
                    upTo: NSFileProviderSyncAnchor(Data(anchor.utf8)), moreComing: more)
            case let .refused(why, item):
                observer.finishEnumeratingWithError(error(for: why, item: item, id: nil))
            default:
                observer.finishEnumeratingWithError(error(for: .later, item: nil, id: nil))
            }
        }
    }
}

/// Goes through the system's own list of what it has the content of, and tells the daemon all of it, or nothing.
final class Materialized: NSObject, NSFileProviderEnumerationObserver {
    private static let part = 1000
    private static let lock = NSLock()
    private static var last: UInt64 = 0

    private let link: Link
    private let list: NSFileProviderEnumerator
    private let done: () -> Void
    /// A list that was begun later says more.
    private let number: UInt64
    private var ids: [String] = []
    /// Keeps this alive until the end: the list does not say that it does.
    private var own: Materialized?

    init(_ link: Link, _ list: NSFileProviderEnumerator, done: @escaping () -> Void) {
        self.link = link
        self.list = list
        self.done = done
        // `Self` is only there once everything is set.
        Materialized.lock.lock()
        Materialized.last += 1
        number = Materialized.last
        Materialized.lock.unlock()
    }

    func start() {
        own = self
        list.enumerateItems(for: self, startingAt: NSFileProviderPage(NSFileProviderPage.initialPageSortedByName as Data))
    }

    func didEnumerate(_ items: [NSFileProviderItemProtocol]) {
        ids += items.filter { $0.itemIdentifier != .rootContainer }.map(\.itemIdentifier.rawValue)
    }

    func finishEnumerating(upTo page: NSFileProviderPage?) {
        if let page {
            list.enumerateItems(for: self, startingAt: page)
            return
        }
        // One part also when it has nothing: that says something too.
        let parts = max(1, (ids.count + Self.part - 1) / Self.part)
        for part in 0..<parts {
            let some = ids.dropFirst(part * Self.part).prefix(Self.part)
            link.say(.materialized(list: number, part: part, of: parts, ids: Array(some)))
        }
        end()
    }

    func finishEnumeratingWithError(_ error: Error) {
        // Half a list would say that the rest was given up.
        log.error("the list of downloaded files ended early: \((error as NSError).code)")
        end()
    }

    private func end() {
        list.invalidate()
        done()
        own = nil
    }
}
