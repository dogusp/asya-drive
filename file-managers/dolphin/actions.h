// SPDX-License-Identifier: GPL-3.0-or-later
#pragma once

#include "reader.h"

#include <KAbstractFileItemActionPlugin>

#include <QElapsedTimer>
#include <QHash>
#include <QPointer>
#include <QTimer>

#include <vector>

class QAction;

/// What was answered for the files of the last right clicks. Dolphin's selection mode makes its
/// buttons anew with every file that is selected, and never again when an answer comes later.
class KnownStates
{
public:
    static constexpr qsizetype most = 1000;

    KnownStates();
    void remember(const QList<Answer> &answers);
    void forget(const QList<QByteArray> &paths);
    /// Unknown when it was never answered or too long ago.
    AdState of(const QByteArray &path) const;
    qsizetype size() const;

private:
    struct Known {
        AdState state;
        qint64 since;
    };
    QHash<QByteArray, Known> m_known;
    QElapsedTimer m_clock;
};

/// The entries of one right click. They start from what is known. When that isn't all, the answers
/// are waited for a moment that nobody notices; without them the entries are those for files nothing
/// is known of, and become the right ones when the answers come.
class AsyaDriveMenu : public QObject
{
    Q_OBJECT

public:
    AsyaDriveMenu(const QList<QByteArray> &paths, KnownStates &known, QObject *parent);
    ~AsyaDriveMenu() override;

    /// Those that are to be seen; all, when it can still change which ones that are.
    QList<QAction *> actions() const;

private:
    bool allKnown() const;
    void set(const QList<Answer> &answers);
    QAction *add(const char *name);
    void take(const QList<Answer> &answers);
    void show();
    void run(AdAction action);

    QList<QByteArray> m_paths;
    QHash<QByteArray, size_t> m_places;
    std::vector<AdState> m_states;
    KnownStates &m_known;
    AdMenu m_menu = {};
    Reader m_reader;
    QTimer m_soon;
    QPointer<QAction> m_download;
    QPointer<QAction> m_keep;
    QPointer<QAction> m_keptByFolder;
    QPointer<QAction> m_freeUp;
};

/// The right-click menu in Dolphin.
class AsyaDriveActions : public KAbstractFileItemActionPlugin
{
    Q_OBJECT

public:
    explicit AsyaDriveActions(QObject *parent, const QVariantList & = {});
    ~AsyaDriveActions() override;

    QList<QAction *> actions(const KFileItemListProperties &selection, QWidget *window) override;

private:
    AdFolders *m_folders;
    KnownStates m_known;
    /// The last right click's; a menu is asked for only when the one before is closed.
    QPointer<AsyaDriveMenu> m_last;
};
