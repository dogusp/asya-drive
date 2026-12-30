// SPDX-License-Identifier: GPL-3.0-or-later
#pragma once

#include "reader.h"

#include <KOverlayIconPlugin>

#include <QElapsedTimer>
#include <QHash>
#include <QTimer>
#include <QUrl>

/// The marks on the icons in Dolphin, on the desktop and in KDE's file dialogs.
///
/// getOverlays is called on the drawing thread for each file: it answers from what is known and asks
/// for the rest. Asya Drive's signal says when to ask again.
class AsyaDriveOverlays : public KOverlayIconPlugin
{
    Q_OBJECT
    Q_PLUGIN_METADATA(IID "io.github.dogusp.AsyaDrive.overlays")

public:
    explicit AsyaDriveOverlays(QObject *parent = nullptr);
    ~AsyaDriveOverlays() override;

    QStringList getOverlays(const QUrl &item) override;

    /// How many files are remembered, for the tests: it stays bounded.
    qsizetype remembered() const;

public Q_SLOTS:
    /// Something changed somewhere: what is known is asked for again, soon but not at once.
    void askAgain();

private:
    struct Known {
        QUrl url;
        AdMark mark = AD_MARK_NONE;
        qint64 asked = 0;
        qint64 wanted = 0;
        bool waiting = false;
    };

    void take(const QList<Answer> &answers);
    void askForAll();
    void forgetOldest();
    void listen();

    AdFolders *m_folders;
    Reader m_reader;
    QHash<QByteArray, Known> m_known;
    QElapsedTimer m_clock;
    QTimer m_again;
    /// How many answers of askForAll are still to come, when it began and how long the last took.
    qsizetype m_left = 0;
    qint64 m_began = 0;
    qint64 m_took = 0;
    bool m_changedMeanwhile = false;
    /// The reader took no more questions.
    bool m_refused = false;
    bool m_listening = false;
};
