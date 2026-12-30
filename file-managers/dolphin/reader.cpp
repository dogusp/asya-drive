// SPDX-License-Identifier: GPL-3.0-or-later
#include "reader.h"

#include <QFile>

#include <condition_variable>
#include <deque>
#include <mutex>
#include <system_error>
#include <thread>
#include <utility>

struct Reader::Shared {
    std::mutex lock;
    std::condition_variable wake;
    std::condition_variable came;
    std::deque<QByteArray> asked;
    QList<Answer> answers;
    /// A call that will tell `answers` is on its way.
    bool telling = false;
    /// Null once the reader is gone; then the thread ends.
    Reader *reader = nullptr;
    bool running = false;
};

void readAll(const std::shared_ptr<Reader::Shared> &shared)
{
    std::unique_lock lock(shared->lock);
    while (true) {
        shared->wake.wait(lock, [&] {
            return shared->reader == nullptr || !shared->asked.empty();
        });
        if (shared->reader == nullptr) {
            return;
        }
        const QByteArray path = std::move(shared->asked.front());
        shared->asked.pop_front();
        lock.unlock();
        const AdState state = ad_state_read(path.constData());
        lock.lock();
        // The lock is held, so the reader is still whole; it drops the call if it goes before.
        Reader *const reader = shared->reader;
        if (reader == nullptr) {
            return;
        }
        shared->answers.append({path, state});
        shared->came.notify_all();
        if (!std::exchange(shared->telling, true)) {
            QMetaObject::invokeMethod(reader, &Reader::tell, Qt::QueuedConnection);
        }
    }
}

Reader::Reader(QObject *parent)
    : QObject(parent)
    , m_shared(std::make_shared<Shared>())
{
    m_shared->reader = this;
}

Reader::~Reader()
{
    const std::lock_guard lock(m_shared->lock);
    m_shared->reader = nullptr;
    m_shared->asked.clear();
    m_shared->wake.notify_all();
}

bool Reader::ask(const QList<QByteArray> &paths)
{
    const std::lock_guard lock(m_shared->lock);
    if (qsizetype(m_shared->asked.size()) + paths.size() > mostAsked) {
        return false;
    }
    if (!m_shared->running) {
        try {
            // On its own: joining it could wait for a file system that doesn't answer.
            std::thread(readAll, m_shared).detach();
        } catch (const std::system_error &) {
            return false;
        }
        m_shared->running = true;
    }
    m_shared->asked.insert(m_shared->asked.end(), paths.cbegin(), paths.cend());
    m_shared->wake.notify_all();
    return true;
}

QList<Answer> Reader::waitFor(qsizetype count, std::chrono::milliseconds most)
{
    std::unique_lock lock(m_shared->lock);
    m_shared->came.wait_for(lock, most, [&] {
        return m_shared->answers.size() >= count;
    });
    return std::exchange(m_shared->answers, {});
}

void Reader::tell()
{
    QList<Answer> answers;
    {
        const std::lock_guard lock(m_shared->lock);
        m_shared->telling = false;
        answers = std::exchange(m_shared->answers, {});
    }
    if (!answers.isEmpty()) {
        Q_EMIT answered(answers);
    }
}

QByteArray diskPath(const QString &path)
{
    const QByteArray bytes = QFile::encodeName(path);
    if (path.contains(QChar::ReplacementCharacter) || bytes.contains('\0') || QFile::decodeName(bytes) != path) {
        return {};
    }
    return bytes;
}
