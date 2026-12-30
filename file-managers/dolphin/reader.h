// SPDX-License-Identifier: GPL-3.0-or-later
#pragma once

#include "asya_drive_files.h"

#include <QByteArray>
#include <QList>
#include <QObject>
#include <QString>

#include <chrono>
#include <memory>

/// What was answered for one file or folder.
struct Answer {
    QByteArray path;
    AdState state;
};

/// Asks our file system on a thread of its own, one path after the other, and answers on the thread
/// of this object, with all that have come by then. A file system that doesn't answer holds up that
/// thread and nothing else: neither this object's end nor the program's waits for it.
class Reader : public QObject
{
    Q_OBJECT

public:
    explicit Reader(QObject *parent = nullptr);
    ~Reader() override;

    /// So many may wait to be asked; a file system that doesn't answer would let them grow forever.
    static constexpr qsizetype mostAsked = 10000;

    /// False when none of them was asked, for want of a thread or because too many wait already: then
    /// no answer comes.
    bool ask(const QList<QByteArray> &paths);

    /// Takes the answers that `answered` hasn't told yet, once there are `count` or the time is over,
    /// whichever comes first. Those are then not told again.
    QList<Answer> waitFor(qsizetype count, std::chrono::milliseconds most);

    struct Shared;

Q_SIGNALS:
    void answered(const QList<Answer> &answers);

private:
    friend void readAll(const std::shared_ptr<Shared> &shared);
    void tell();

    std::shared_ptr<Shared> m_shared;
};

/// The name's bytes on the disk; empty when Qt has lost them. Qt keeps names as text, and what is no
/// UTF-8 becomes U+FFFD: the bytes made from that again could be another file's name.
QByteArray diskPath(const QString &path);
