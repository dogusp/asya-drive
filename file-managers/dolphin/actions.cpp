// SPDX-License-Identifier: GPL-3.0-or-later
#include "actions.h"

#include <KFileItem>
#include <KFileItemListProperties>
#include <KPluginFactory>

#include <QAction>
#include <QIcon>
#include <QLoggingCategory>

#include <algorithm>
#include <chrono>
#include <system_error>
#include <thread>

#ifndef ASYA_DRIVE_CLI
#error "ASYA_DRIVE_CLI must be the path of asya-drive-cli"
#endif
#ifndef ASYA_DRIVE_MOUNTS
#define ASYA_DRIVE_MOUNTS "/proc/self/mountinfo"
#endif

K_PLUGIN_CLASS_WITH_JSON(AsyaDriveActions, "actions.json")

Q_LOGGING_CATEGORY(fileManagerLog, "asya-drive.file-manager", QtWarningMsg)

namespace
{
using namespace std::chrono_literals;

// The longest a right click is held up, all in all.
constexpr auto waitAtMost = 50ms;
// The state of a file seldom changes from one click to the next.
constexpr qint64 knownFor = 10000;
// With so many files the entries are worked out anew only now and then while answers come.
constexpr size_t manyFiles = 500;
constexpr auto nowAndThen = 50ms;
}

KnownStates::KnownStates()
{
    m_clock.start();
}

void KnownStates::remember(const QList<Answer> &answers)
{
    for (const Answer &answer : answers) {
        if (m_known.size() >= most && !m_known.contains(answer.path)) {
            m_known.clear();
        }
        m_known.insert(answer.path, {answer.state, m_clock.elapsed()});
    }
}

void KnownStates::forget(const QList<QByteArray> &paths)
{
    for (const QByteArray &path : paths) {
        m_known.remove(path);
    }
}

AdState KnownStates::of(const QByteArray &path) const
{
    const auto known = m_known.constFind(path);
    if (known == m_known.constEnd() || m_clock.elapsed() - known->since > knownFor) {
        return {AD_PLACE_UNKNOWN, AD_KEEP_UNKNOWN};
    }
    return known->state;
}

qsizetype KnownStates::size() const
{
    return m_known.size();
}

AsyaDriveMenu::AsyaDriveMenu(const QList<QByteArray> &paths, KnownStates &known, QObject *parent)
    : QObject(parent)
    , m_paths(paths)
    , m_known(known)
{
    m_places.reserve(paths.size());
    m_states.reserve(size_t(paths.size()));
    for (const QByteArray &path : paths) {
        m_places.insert(path, m_states.size());
        m_states.push_back(known.of(path));
    }
    m_download = add("asya_drive_download");
    m_keep = add("asya_drive_keep");
    m_keptByFolder = add("asya_drive_kept_by_folder");
    m_freeUp = add("asya_drive_free_up");
    m_download->setText(QString::fromLatin1(ad_action_text(AD_ACTION_DOWNLOAD)));
    m_keptByFolder->setText(QStringLiteral(AD_KEPT_BY_FOLDER_TEXT));
    m_keptByFolder->setEnabled(false);
    m_freeUp->setText(QString::fromLatin1(ad_action_text(AD_ACTION_FREE_UP)));
    connect(m_download, &QAction::triggered, this, [this] {
        run(AD_ACTION_DOWNLOAD);
    });
    // What it does is what it says at that moment.
    connect(m_keep, &QAction::triggered, this, [this] {
        run(m_menu.stop_keeping ? AD_ACTION_STOP_KEEPING : AD_ACTION_KEEP);
    });
    connect(m_freeUp, &QAction::triggered, this, [this] {
        run(AD_ACTION_FREE_UP);
    });
    connect(&m_reader, &Reader::answered, this, &AsyaDriveMenu::take);
    m_soon.setSingleShot(true);
    m_soon.setInterval(nowAndThen);
    connect(&m_soon, &QTimer::timeout, this, &AsyaDriveMenu::show);
    // What is known is asked for all the same: it may be of ten seconds ago.
    if (m_reader.ask(paths) && !allKnown()) {
        set(m_reader.waitFor(paths.size(), waitAtMost));
    }
    show();
}

AsyaDriveMenu::~AsyaDriveMenu() = default;

QAction *AsyaDriveMenu::add(const char *name)
{
    auto *const action = new QAction(this);
    action->setObjectName(QString::fromLatin1(name));
    action->setIcon(QIcon::fromTheme(QStringLiteral("io.github.dogusp.AsyaDrive")));
    return action;
}

QList<QAction *> AsyaDriveMenu::actions() const
{
    QList<QAction *> all{m_download.data(), m_keep.data(), m_keptByFolder.data(), m_freeUp.data()};
    if (allKnown()) {
        all.removeIf([](const QAction *action) {
            return !action->isVisible();
        });
    }
    return all;
}

bool AsyaDriveMenu::allKnown() const
{
    return std::none_of(m_states.cbegin(), m_states.cend(), [](const AdState &state) {
        return state.place == AD_PLACE_UNKNOWN;
    });
}

void AsyaDriveMenu::take(const QList<Answer> &answers)
{
    set(answers);
    if (m_states.size() <= manyFiles) {
        show();
    } else if (!m_soon.isActive()) {
        m_soon.start();
    }
}

void AsyaDriveMenu::set(const QList<Answer> &answers)
{
    m_known.remember(answers);
    for (const Answer &answer : answers) {
        const auto place = m_places.constFind(answer.path);
        if (place != m_places.constEnd()) {
            m_states[*place] = answer.state;
        }
    }
}

void AsyaDriveMenu::show()
{
    m_menu = ad_menu_for(m_states.data(), m_states.size());
    // Whoever shows the menu may have deleted them.
    if (m_download == nullptr || m_keep == nullptr || m_keptByFolder == nullptr || m_freeUp == nullptr) {
        return;
    }
    m_download->setVisible(m_menu.download);
    m_keep->setText(QString::fromLatin1(ad_action_text(m_menu.stop_keeping ? AD_ACTION_STOP_KEEPING : AD_ACTION_KEEP)));
    m_keep->setVisible(m_menu.keep || m_menu.stop_keeping);
    m_keptByFolder->setVisible(m_menu.kept_by_folder);
    m_freeUp->setVisible(m_menu.free_up);
}

void AsyaDriveMenu::run(AdAction action)
{
    // It is about to change.
    m_known.forget(m_paths);
    const QList<QByteArray> paths = m_paths;
    try {
        // On its own: it waits for the program, and Dolphin may be closed before that ends.
        std::thread([paths, action] {
            std::vector<const char *> names;
            names.reserve(size_t(paths.size()));
            for (const QByteArray &path : paths) {
                names.push_back(path.constData());
            }
            const int status = ad_run(ASYA_DRIVE_CLI, action, names.data(), names.size());
            if (ad_run_untold(status)) {
                // No names: the log is read by others.
                qCWarning(fileManagerLog, "%s could not be run for a choice in the menu (status %d)", ASYA_DRIVE_CLI, status);
            }
        }).detach();
    } catch (const std::system_error &) {
        qCWarning(fileManagerLog, "%s could not be run for a choice in the menu: no thread", ASYA_DRIVE_CLI);
    }
}

AsyaDriveActions::AsyaDriveActions(QObject *parent, const QVariantList &)
    : KAbstractFileItemActionPlugin(parent)
    , m_folders(ad_folders_new(ASYA_DRIVE_MOUNTS))
{
}

AsyaDriveActions::~AsyaDriveActions()
{
    // It looks into what this object knows.
    delete m_last.data();
    ad_folders_free(m_folders);
}

QList<QAction *> AsyaDriveActions::actions(const KFileItemListProperties &selection, QWidget *)
{
    delete m_last.data();
    ad_folders_refresh(m_folders);
    const KFileItemList items = selection.items();
    QList<QByteArray> paths;
    paths.reserve(items.size());
    for (const KFileItem &item : items) {
        // One that isn't ours, and there is no menu: half of what is selected would be a riddle.
        const QByteArray path = diskPath(item.localPath());
        if (path.isEmpty() || !ad_folders_inside(m_folders, path.constData())) {
            return {};
        }
        paths.append(path);
    }
    if (paths.isEmpty() || !ad_program_here(ASYA_DRIVE_CLI)) {
        return {};
    }
    m_last = new AsyaDriveMenu(paths, m_known, this);
    return m_last->actions();
}

#include "actions.moc"
