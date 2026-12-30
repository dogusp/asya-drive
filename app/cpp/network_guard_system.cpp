// SPDX-License-Identifier: GPL-3.0-or-later
#include "asya-drive/cpp/network_guard_platform.h"

#include <QtCore/QLibraryInfo>

namespace asya_drive::platform {

// On Windows and macOS Qt is part of the program's own package, which the user may have installed for themselves and
// then owns, the program with it: who may write says nothing. What counts there is that the modules lie where the Qt
// that is running has its own. No variable of the environment changes that place, and whoever can change what is in it
// can change this program.
QStringList module_folders(const QQmlEngine&)
{
    return { QLibraryInfo::path(QLibraryInfo::QmlImportsPath) };
}

bool judging_writable()
{
    return false;
}

bool user_can_change(const QString&)
{
    return false;
}

} // namespace asya_drive::platform
