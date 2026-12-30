// SPDX-License-Identifier: GPL-3.0-or-later
#include "overlays.h"

#include <QDBusConnection>

#include <algorithm>
#include <utility>
#include <vector>

#ifndef ASYA_DRIVE_MOUNTS
#define ASYA_DRIVE_MOUNTS "/proc/self/mountinfo"
#endif

namespace
{
// Dolphin asks again and again for a file while it draws; what was answered just now still holds.
constexpr qint64 freshFor = 2000;
// How many files are remembered. Dolphin asks for those in view and some hundred around them.
constexpr qsizetype mostKnown = 5000;
// Asking for all again: at the soonest after this, and never more than a tenth of the time.
constexpr qint64 soonestAgain = 1000;
constexpr qint64 restFactor = 10;
constexpr qint64 latestAgain = 60000;

QStringList iconsOf(AdMark mark)
{
    const char *const icon = ad_mark_icon(mark);
    return icon == nullptr ? QStringList() : QStringList(QString::fromLatin1(icon));
}
}

AsyaDriveOverlays::AsyaDriveOverlays(QObject *parent)
    : KOverlayIconPlugin(parent)
    , m_folders(ad_folders_new(ASYA_DRIVE_MOUNTS))
{
    m_clock.start();
    m_again.setSingleShot(true);
    connect(&m_again, &QTimer::timeout, this, &AsyaDriveOverlays::askForAll);
    connect(&m_reader, &Reader::answered, this, &AsyaDriveOverlays::take);
}

AsyaDriveOverlays::~AsyaDriveOverlays()
{
    ad_folders_free(m_folders);
}

QStringList AsyaDriveOverlays::getOverlays(const QUrl &item)
{
    if (!item.isLocalFile()) {
        return {};
    }
    const QByteArray path = diskPath(item.toLocalFile());
    ad_folders_refresh(m_folders);
    if (path.isEmpty() || !ad_folders_inside(m_folders, path.constData())) {
        return {};
    }
    listen();
    const qint64 now = m_clock.elapsed();
    auto known = m_known.find(path);
    if (known == m_known.end()) {
        if (m_known.size() >= mostKnown) {
            forgetOldest();
        }
        known = m_known.insert(path, Known{});
        known->url = item;
        known->asked = now - freshFor - 1;
    }
    known->wanted = now;
    if (!known->waiting && now - known->asked > freshFor) {
        known->waiting = m_reader.ask({path});
        m_refused |= !known->waiting;
    }
    return iconsOf(known->mark);
}

qsizetype AsyaDriveOverlays::remembered() const
{
    return m_known.size();
}

void AsyaDriveOverlays::take(const QList<Answer> &answers)
{
    const qint64 now = m_clock.elapsed();
    std::vector<std::pair<QUrl, AdMark>> changed;
    for (const Answer &answer : answers) {
        const auto known = m_known.find(answer.path);
        if (known == m_known.end()) {
            continue;
        }
        const AdMark mark = ad_state_mark(answer.state);
        known->waiting = false;
        known->asked = now;
        if (known->mark != mark) {
            known->mark = mark;
            changed.emplace_back(known->url, mark);
        }
    }
    if (m_left > 0) {
        m_left -= std::min(m_left, qsizetype(answers.size()));
        if (m_left == 0) {
            m_took = now - m_began;
            if (std::exchange(m_changedMeanwhile, false)) {
                askAgain();
            }
        }
    }
    // It answers again: what it did not take meanwhile is asked for now.
    if (std::exchange(m_refused, false)) {
        askAgain();
    }
    // Last: whoever hears it may call getOverlays, which changes what is known.
    for (const auto &[url, mark] : changed) {
        Q_EMIT overlaysChanged(url, iconsOf(mark));
    }
}

void AsyaDriveOverlays::askAgain()
{
    if (m_left > 0) {
        m_changedMeanwhile = true;
    } else if (!m_again.isActive() && !m_known.isEmpty()) {
        m_again.start(int(std::clamp(m_took * restFactor, soonestAgain, latestAgain)));
    }
}

void AsyaDriveOverlays::askForAll()
{
    QList<QByteArray> paths;
    for (auto known = m_known.begin(); known != m_known.end(); ++known) {
        if (!known->waiting) {
            known->waiting = true;
            paths.append(known.key());
        }
    }
    m_left = paths.size();
    m_began = m_clock.elapsed();
    if (!m_reader.ask(paths)) {
        // Those that wait already are still answered.
        m_left = 0;
        m_refused = true;
        for (const QByteArray &path : std::as_const(paths)) {
            m_known[path].waiting = false;
        }
    }
}

void AsyaDriveOverlays::forgetOldest()
{
    std::vector<qint64> wanted;
    wanted.reserve(size_t(m_known.size()));
    for (const Known &known : std::as_const(m_known)) {
        wanted.push_back(known.wanted);
    }
    const auto middle = wanted.begin() + std::ptrdiff_t(wanted.size() / 2);
    std::nth_element(wanted.begin(), middle, wanted.end());
    const qint64 oldest = *middle;
    m_known.removeIf([oldest](const QHash<QByteArray, Known>::iterator &known) {
        return known.value().wanted <= oldest;
    });
}

void AsyaDriveOverlays::listen()
{
    if (m_listening) {
        return;
    }
    // Without a sender's name: asking the bus for its owner would wait on this thread. Anybody could
    // send this signal, and all it does is that the marks are read again, at most once a second.
    m_listening = true;
    QDBusConnection::sessionBus().connect(QString(),
                                          QStringLiteral(AD_BUS_PATH),
                                          QStringLiteral(AD_BUS_INTERFACE),
                                          QStringLiteral(AD_BUS_SIGNAL),
                                          this,
                                          SLOT(askAgain()));
}
