// SPDX-License-Identifier: GPL-3.0-or-later
#include "asya-drive/cpp/network_guard_platform.h"

#include <QtCore/QFile>
#include <QtQml/QQmlEngine>

#include <cstddef>
#include <vector>

#include <sys/stat.h>
#include <sys/statvfs.h>
#include <unistd.h>

namespace {

// Whether `path` is a part of the Flatpak the window runs in: the app's own files (/app) or its
// runtime's (/usr), mounted read-only. In a Flatpak installed for one user they belong to that
// user, Qt and this program with them, so who owns them says nothing here: whoever can change
// Qt's QML modules can change this program. Outside a sandbox there is no /.flatpak-info, which
// only root could create.
bool is_of_the_sandbox(const QString& path)
{
    static const bool sandboxed = QFile::exists(QStringLiteral("/.flatpak-info"));
    if (!sandboxed
        || !(path.startsWith(QLatin1String("/usr/")) || path.startsWith(QLatin1String("/app/")))) {
        return false;
    }
    struct statvfs mounted {};
    return ::statvfs(QFile::encodeName(path).constData(), &mounted) == 0
        && (mounted.f_flag & ST_RDONLY) != 0;
}

} // namespace

namespace asya_drive::platform {

QStringList module_folders(const QQmlEngine& engine)
{
    return engine.importPathList();
}

// Whether the user running the window could change what `path` holds, or replace it: it is
// theirs, or its group (one of the user's) or everyone may write to it. A path that cannot be
// examined counts as changeable.
//
// Judged by ownership and mode rather than access(W_OK): a folder of the user's own with its
// write bits off is still one they can open up again.
bool user_can_change(const QString& path)
{
    if (is_of_the_sandbox(path)) {
        return false;
    }
    struct stat status {};
    if (::stat(QFile::encodeName(path).constData(), &status) != 0) {
        return true;
    }
    if (status.st_uid == ::geteuid() || (status.st_mode & S_IWOTH) != 0) {
        return true;
    }
    if ((status.st_mode & S_IWGRP) == 0) {
        return false;
    }
    if (status.st_gid == ::getegid()) {
        return true;
    }
    const int count = ::getgroups(0, nullptr);
    if (count < 0) {
        return true;
    }
    std::vector<gid_t> groups(static_cast<std::size_t>(count));
    if (::getgroups(count, groups.data()) < 0) {
        return true;
    }
    for (const gid_t group : groups) {
        if (group == status.st_gid) {
            return true;
        }
    }
    return false;
}

// Whether the writable-folder rule applies: not for root, who owns Qt's own folders, so the rule
// would refuse everything.
bool judging_writable() { return ::geteuid() != 0; }

} // namespace asya_drive::platform
