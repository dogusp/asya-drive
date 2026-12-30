// Reads the examples both sides are tested against, and ends with an error when one is not understood or not written the
// same. The daemon's test is in `crates/file-provider/src/message.rs`.

import Foundation

func check(_ isRight: Bool, _ what: String) {
    if !isRight {
        FileHandle.standardError.write(Data("FAILED: \(what)\n".utf8))
        exit(1)
    }
}

/// Without what is `null`, which this side leaves out.
func bare(_ value: Any) -> Any {
    if let fields = value as? [String: Any] {
        return fields.filter { !($0.value is NSNull) }.mapValues(bare)
    }
    if let list = value as? [Any] {
        return list.map(bare)
    }
    return value
}

let path = CommandLine.arguments[1]
let examples =
    try JSONSerialization.jsonObject(with: Data(contentsOf: URL(fileURLWithPath: path))) as! [String: Any]
check(examples["protocol"] as? Int == messageProtocol, "the protocol's number")

let asked: [Ask] = [
    .item(id: "0a1b-7"),
    .list(folder: "root", page: nil),
    .list(folder: "0a1b-7", page: "12"),
    .anchor,
    .changes(anchor: "0a1b:12"),
    .fetch(id: "0a1b-8", finder: true),
    .finished(fetch: 6, copied: true),
    .create(
        new: New(
            parent: "root", name: "Año \"1\".txt", kind: .file, modified: Time(s: 1_700_000_000, n: 5),
            contents: true, empty: false), mayExist: false),
    .modify(id: "0a1b-8", base: "o.12", name: "b.txt", parent: nil, modified: nil, contents: false),
    .delete(id: "0a1b-8", base: "o.12", recursive: true),
    .materialized(list: 3, part: 0, of: 1, ids: ["0a1b-7"]),
    .imported,
]
let wanted = examples["asked"] as! [Any]
check(wanted.count == asked.count, "as many questions as there are kinds")
for (at, ask) in asked.enumerated() {
    let bytes = try JSONEncoder().encode(Asked(n: UInt64(at + 1), ask: ask))
    let written = try JSONSerialization.jsonObject(with: bytes) as! NSDictionary
    check(written.isEqual(bare(wanted[at])), "question \(at + 1): \(written)")
}

let told = try (examples["told"] as! [Any]).map { example in
    try JSONDecoder().decode(Told.self, from: JSONSerialization.data(withJSONObject: example))
}
check(told.count == 11, "as many answers as there are kinds")
if case let .item(facts, fetch) = told[0].tell {
    check(facts.name == "Photos" && facts.folder && facts.kept && !fetch, "an item")
    check(abs(facts.modified.date.timeIntervalSince1970) < 0.001, "a time before 1970")
} else {
    check(false, "an item")
}
if case .page(let items, "12") = told[1].tell { check(items.isEmpty, "a page") } else { check(false, "a page") }
if case .anchor("0a1b:12") = told[2].tell {} else { check(false, "an anchor") }
if case .changes(_, ["0a1b-9"], "0a1b:13", false) = told[3].tell {} else { check(false, "changes") }
if case .content(let facts) = told[4].tell { check(facts.size == 5, "a content") } else { check(false, "a content") }
if case .progress(2, 5) = told[5].tell {} else { check(false, "progress") }
if case .done = told[6].tell {} else { check(false, "done") }
if case .refused(.notDeleted, nil) = told[7].tell {} else { check(false, "a refusal") }
if case .refused(.noSuchItem, nil) = told[8].tell {} else { check(false, "a refusal") }
if case .refused(.noSuchFolder, nil) = told[9].tell {} else { check(false, "a refusal") }
if case .refused(.holdsOthers, nil) = told[10].tell {} else { check(false, "a refusal") }
print("the messages are the same on both sides")
