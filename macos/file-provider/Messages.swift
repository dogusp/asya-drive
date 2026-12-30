// What the extension and the daemon say to each other. The other side is `crates/file-provider/src/message.rs`, and
// both are tested against `crates/file-provider/tests/messages.json`.

import Foundation

/// Which layout this is.
let messageProtocol = 1

/// A moment.
struct Time: Codable, Equatable {
    /// Seconds since 1970.
    var s: Int64
    /// Nanoseconds after them.
    var n: UInt32

    init(s: Int64, n: UInt32) {
        self.s = s
        self.n = n
    }

    init(_ date: Date) {
        let since = date.timeIntervalSince1970
        let whole = since.rounded(.down)
        s = Int64(whole)
        n = UInt32(min(999_999_999, max(0, ((since - whole) * 1_000_000_000).rounded())))
    }

    var date: Date {
        Date(timeIntervalSince1970: Double(s) + Double(n) / 1_000_000_000)
    }
}

/// What was made.
struct New: Encodable {
    enum Kind: String, Encodable {
        case file, folder, other
    }

    var parent: String
    var name: String
    var kind: Kind
    var modified: Time?
    var contents: Bool
    /// There is no content because it is an empty file.
    var empty: Bool
}

/// What the system wants to know, or did.
enum Ask {
    case item(id: String)
    case list(folder: String, page: String?)
    case anchor
    case changes(anchor: String)
    case fetch(id: String, finder: Bool)
    case finished(fetch: UInt64, copied: Bool)
    case create(new: New, mayExist: Bool)
    case modify(id: String, base: String, name: String?, parent: String?, modified: Time?, contents: Bool)
    case delete(id: String, base: String, recursive: Bool)
    case materialized(list: UInt64, part: Int, of: Int, ids: [String])
    case imported
}

/// A question with its number.
struct Asked: Encodable {
    var n: UInt64
    var ask: Ask
}

/// The name of a field that is only known when it is written.
private struct Key: CodingKey {
    var stringValue: String
    var intValue: Int? { nil }

    init(_ name: String) { stringValue = name }
    init?(stringValue: String) { self.stringValue = stringValue }
    init?(intValue: Int) { nil }
}

extension Ask: Encodable {
    func encode(to encoder: Encoder) throws {
        let alone: String? =
            switch self {
            case .anchor: "anchor"
            case .imported: "imported"
            default: nil
            }
        if let alone {
            var to = encoder.singleValueContainer()
            try to.encode(alone)
            return
        }
        var outer = encoder.container(keyedBy: Key.self)
        func fields(_ name: String) -> KeyedEncodingContainer<Key> {
            outer.nestedContainer(keyedBy: Key.self, forKey: Key(name))
        }
        switch self {
        case .anchor, .imported:
            break
        case let .item(id):
            var to = fields("item")
            try to.encode(id, forKey: Key("id"))
        case let .list(folder, page):
            var to = fields("list")
            try to.encode(folder, forKey: Key("folder"))
            try to.encodeIfPresent(page, forKey: Key("page"))
        case let .changes(anchor):
            var to = fields("changes")
            try to.encode(anchor, forKey: Key("anchor"))
        case let .fetch(id, finder):
            var to = fields("fetch")
            try to.encode(id, forKey: Key("id"))
            try to.encode(finder, forKey: Key("finder"))
        case let .finished(fetch, copied):
            var to = fields("finished")
            try to.encode(fetch, forKey: Key("fetch"))
            try to.encode(copied, forKey: Key("copied"))
        case let .create(new, mayExist):
            var to = fields("create")
            try to.encode(new, forKey: Key("new"))
            try to.encode(mayExist, forKey: Key("mayExist"))
        case let .modify(id, base, name, parent, modified, contents):
            var to = fields("modify")
            try to.encode(id, forKey: Key("id"))
            try to.encode(base, forKey: Key("base"))
            try to.encodeIfPresent(name, forKey: Key("name"))
            try to.encodeIfPresent(parent, forKey: Key("parent"))
            try to.encodeIfPresent(modified, forKey: Key("modified"))
            try to.encode(contents, forKey: Key("contents"))
        case let .delete(id, base, recursive):
            var to = fields("delete")
            try to.encode(id, forKey: Key("id"))
            try to.encode(base, forKey: Key("base"))
            try to.encode(recursive, forKey: Key("recursive"))
        case let .materialized(list, part, of, ids):
            var to = fields("materialized")
            try to.encode(list, forKey: Key("list"))
            try to.encode(part, forKey: Key("part"))
            try to.encode(of, forKey: Key("of"))
            try to.encode(ids, forKey: Key("ids"))
        }
    }
}

/// An item, as the daemon tells it.
struct ItemFacts: Decodable, Equatable {
    var id: String
    var parent: String
    var name: String
    var folder: Bool
    var size: UInt64
    var modified: Time
    var version: String
    var kept: Bool
}

/// Why something was not done.
enum Refusal: String, Decodable {
    case noSuchItem = "no_such_item"
    case noSuchFolder = "no_such_folder"
    case taken
    case notDeleted = "not_deleted"
    case notEmpty = "not_empty"
    case holdsOthers = "holds_others"
    case cannotSync = "cannot_sync"
    case leftOut = "left_out"
    case offline
    case notAllowed = "not_allowed"
    case noRoom = "no_room"
    case stopped
    case later
}

/// What the daemon says.
enum Tell {
    case item(ItemFacts, fetch: Bool)
    case page([ItemFacts], next: String?)
    case anchor(String)
    case changes(updated: [ItemFacts], deleted: [String], anchor: String, more: Bool)
    case content(ItemFacts)
    case progress(written: UInt64, size: UInt64)
    case done
    case refused(Refusal, ItemFacts?)
}

/// An answer, or a word in between, with the number of the question.
struct Told: Decodable {
    var n: UInt64
    var tell: Tell
}

extension Tell: Decodable {
    init(from decoder: Decoder) throws {
        if let alone = try? decoder.singleValueContainer().decode(String.self) {
            guard alone == "done" else {
                throw DecodingError.dataCorrupted(
                    .init(codingPath: decoder.codingPath, debugDescription: "an answer of no known kind"))
            }
            self = .done
            return
        }
        let outer = try decoder.container(keyedBy: Key.self)
        guard let kind = outer.allKeys.first else {
            throw DecodingError.dataCorrupted(
                .init(codingPath: decoder.codingPath, debugDescription: "an empty answer"))
        }
        let from = try outer.nestedContainer(keyedBy: Key.self, forKey: kind)
        func get<T: Decodable>(_ name: String) throws -> T {
            try from.decode(T.self, forKey: Key(name))
        }
        switch kind.stringValue {
        case "item":
            self = .item(try get("item"), fetch: try get("fetch"))
        case "page":
            self = .page(try get("items"), next: try from.decodeIfPresent(String.self, forKey: Key("next")))
        case "anchor":
            self = .anchor(try get("anchor"))
        case "changes":
            self = .changes(
                updated: try get("updated"), deleted: try get("deleted"), anchor: try get("anchor"),
                more: try get("more"))
        case "content":
            self = .content(try get("item"))
        case "progress":
            self = .progress(written: try get("written"), size: try get("size"))
        case "refused":
            self = .refused(
                try get("why"), try from.decodeIfPresent(ItemFacts.self, forKey: Key("item")))
        default:
            throw DecodingError.dataCorrupted(
                .init(codingPath: decoder.codingPath, debugDescription: "an answer of no known kind"))
        }
    }
}
