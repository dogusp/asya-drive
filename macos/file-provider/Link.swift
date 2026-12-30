// The extension's end of the connection to the daemon.
//
// The daemon connects, through a service of this extension that macOS gives only to the app it belongs to. Whoever comes
// has to be this user's daemon by its signature too. While nobody is connected every question waits a moment, and is then
// answered with "the server cannot be reached": the system keeps what it has, and asks again.

import FileProvider
import Foundation
import notify
import os

let log = Logger(subsystem: "io.github.dogusp.AsyaDrive", category: "file-provider")

final class Link: NSObject, NSFileProviderServiceSource, NSXPCListenerDelegate, AsyaDriveExtensionEnd {
    /// Gets every word that comes for a question: `progress` any number of times, anything else once, as the last.
    typealias Hear = (Tell, FileHandle?) -> Void

    private struct Question {
        var bytes: Data
        var file: FileHandle?
        var hear: Hear
        var isSent: Bool
        let isFetch: Bool
        /// When something was last heard of it, or it was sent; by a clock that stands still while the computer sleeps.
        var heard: TimeInterval
    }

    /// How long a question waits for a daemon.
    private static let patience: DispatchTimeInterval = .seconds(10)
    /// How long a daemon may say nothing about a question, in seconds. For a download it says every few seconds that it goes
    /// on.
    private static let silence: TimeInterval = 300

    private let lock = NSLock()
    private let listener = NSXPCListener.anonymous()
    /// The daemon there is.
    private var connection: NSXPCConnection?
    /// Those that have not begun: whose they are is only proven by their first word.
    private var offered: [NSXPCConnection] = []
    private let watch = DispatchSource.makeTimerSource(queue: .global(qos: .utility))
    /// The daemon said which messages it speaks.
    private var isReady = false
    private var questions: [UInt64: Question] = [:]
    /// Not from 1: a daemon can have words left for the instance before this one.
    private var last = UInt64.random(in: 1..<(1 << 52))
    /// Called when a daemon is there.
    var onReady: () -> Void = {}

    let serviceName = NSFileProviderServiceName(rawValue: AsyaDriveServiceName)

    /// Only for programs that may manage the domain.
    var isRestricted: Bool { true }

    override init() {
        super.init()
        listener.delegate = self
        listener.resume()
        watch.schedule(deadline: .now() + 30, repeating: 30, leeway: .seconds(5))
        watch.setEventHandler { [weak self] in self?.giveUpUnheard() }
        watch.resume()
    }

    deinit {
        watch.cancel()
    }

    func makeListenerEndpoint() throws -> NSXPCListenerEndpoint {
        listener.endpoint
    }

    func listener(_: NSXPCListener, shouldAcceptNewConnection new: NSXPCConnection) -> Bool {
        // Written into Info.plist when the app is put together and signed.
        guard
            let requirement = Bundle.main.object(forInfoDictionaryKey: "AsyaDriveDaemonRequirement") as? String,
            !requirement.isEmpty, new.effectiveUserIdentifier == geteuid()
        else {
            log.error("a connection was refused")
            return false
        }
        new.setCodeSigningRequirement(requirement)
        new.exportedInterface = NSXPCInterface(with: AsyaDriveExtensionEnd.self)
        new.exportedObject = self
        new.remoteObjectInterface = NSXPCInterface(with: AsyaDriveDaemonEnd.self)
        let ended = { [weak self, weak new] in
            guard let self, let new else { return }
            self.ended(new)
        }
        new.interruptionHandler = ended
        new.invalidationHandler = ended
        lock.lock()
        offered.append(new)
        lock.unlock()
        new.resume()
        return true
    }

    /// The questions that went to a daemon that is gone. The caller has the lock.
    private func takeSent() -> [Question] {
        let sent = questions.filter { $0.value.isSent }
        for n in sent.keys {
            questions[n] = nil
        }
        return Array(sent.values)
    }

    private func refuse(_ questions: [Question]) {
        for question in questions {
            question.hear(.refused(.offline, nil), nil)
        }
    }

    private func ended(_ which: NSXPCConnection) {
        lock.lock()
        offered.removeAll { $0 === which }
        guard connection === which else {
            lock.unlock()
            which.invalidate()
            return
        }
        connection = nil
        isReady = false
        let lost = takeSent()
        lock.unlock()
        which.invalidate()
        refuse(lost)
    }

    // What the daemon calls.

    func begin(withProtocol version: Int) {
        // macOS checks the requirement with each message: that this one came is the proof.
        guard let new = NSXPCConnection.current() else { return }
        guard version == messageProtocol else {
            log.error("the daemon is of another version")
            return
        }
        lock.lock()
        let old = connection === new ? nil : connection
        guard connection === new || offered.contains(where: { $0 === new }) else {
            // It ended meanwhile.
            lock.unlock()
            return
        }
        offered.removeAll { $0 === new }
        let lost = connection === new ? [] : takeSent()
        connection = new
        isReady = true
        let now = ProcessInfo.processInfo.systemUptime
        // In the order they were asked.
        let waiting = questions.filter { !$0.value.isSent }.sorted { $0.key < $1.key }
        for (n, question) in waiting {
            questions[n]?.isSent = true
            questions[n]?.heard = now
            questions[n]?.file = nil
            send(question.bytes, question.file)
        }
        lock.unlock()
        old?.invalidate()
        refuse(lost)
        onReady()
    }

    func take(_ message: Data, file: FileHandle?) {
        guard let told = try? JSONDecoder().decode(Told.self, from: message) else {
            log.error("an answer is not understood")
            return
        }
        let from = NSXPCConnection.current()
        lock.lock()
        guard let sender = from, sender === connection else {
            lock.unlock()
            return
        }
        let question = questions[told.n]
        if case .progress = told.tell {
            questions[told.n]?.heard = ProcessInfo.processInfo.systemUptime
        } else {
            questions[told.n] = nil
        }
        lock.unlock()
        if let question {
            question.hear(told.tell, file)
        } else if case .content = told.tell {
            // Nobody waits for it any more, and the daemon keeps the file from changing until it hears of that.
            say(.finished(fetch: told.n, copied: false))
        }
    }

    /// The caller has the lock.
    private func send(_ bytes: Data, _ file: FileHandle?) {
        let end = connection?.remoteObjectProxyWithErrorHandler { error in
            // The connection ends as well, and with it the questions.
            log.error("the daemon was not reached: \((error as NSError).code)")
        }
        (end as? AsyaDriveDaemonEnd)?.take(bytes, file: file)
    }

    // What the extension calls.

    /// Asks the daemon. `hear` is called for every word until it says that it was the last. Returns the question's number.
    @discardableResult
    func ask(_ ask: Ask, file: FileHandle? = nil, hear: @escaping Hear) -> UInt64 {
        lock.lock()
        last += 1
        let n = last
        guard let bytes = try? JSONEncoder().encode(Asked(n: n, ask: ask)) else {
            lock.unlock()
            hear(.refused(.later, nil), nil)
            return n
        }
        let isSent = isReady
        var isFetch = false
        if case .fetch = ask {
            isFetch = true
        }
        questions[n] = Question(
            bytes: bytes, file: isSent ? nil : file, hear: hear, isSent: isSent, isFetch: isFetch,
            heard: ProcessInfo.processInfo.systemUptime)
        if isSent {
            send(bytes, file)
        }
        lock.unlock()
        if !isSent {
            call()
            DispatchQueue.global().asyncAfter(deadline: .now() + Self.patience) { [weak self] in
                self?.giveUp(n)
            }
        }
        return n
    }

    /// Says something no answer comes to. Without a daemon there is nobody it would matter to.
    func say(_ ask: Ask) {
        lock.lock()
        last += 1
        if isReady, let bytes = try? JSONEncoder().encode(Asked(n: last, ask: ask)) {
            send(bytes, nil)
        }
        lock.unlock()
    }

    /// Nobody waits for this one any more.
    func forget(_ n: UInt64) {
        lock.lock()
        questions[n] = nil
        lock.unlock()
    }

    /// Lets a daemon that runs know that somebody waits here.
    func call() {
        notify_post(AsyaDriveWaitingName)
    }

    private func giveUp(_ n: UInt64) {
        lock.lock()
        let question = questions[n].flatMap { $0.isSent ? nil : $0 }
        if question != nil {
            questions[n] = nil
        }
        lock.unlock()
        if let question {
            refuse([question])
        }
    }

    /// Ends the questions a daemon is there for but says nothing about: the system asks again.
    private func giveUpUnheard() {
        let since = ProcessInfo.processInfo.systemUptime - Self.silence
        lock.lock()
        let unheard = questions.filter { $0.value.isSent && $0.value.heard < since }
        for n in unheard.keys {
            questions[n] = nil
        }
        lock.unlock()
        for (n, question) in unheard {
            log.error("the daemon said nothing about a question")
            if question.isFetch {
                say(.finished(fetch: n, copied: false))
            }
            question.hear(.refused(.later, nil), nil)
        }
    }

    func close() {
        watch.cancel()
        lock.lock()
        let old = connection
        let others = offered
        offered = []
        connection = nil
        isReady = false
        let left = Array(questions.values)
        questions = [:]
        lock.unlock()
        listener.invalidate()
        old?.invalidate()
        others.forEach { $0.invalidate() }
        refuse(left)
    }
}
