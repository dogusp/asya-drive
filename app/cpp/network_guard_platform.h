// SPDX-License-Identifier: GPL-3.0-or-later
//
// What the network guard (`network_guard.cpp`) asks of the system: which folders of QML modules are as safe as the
// program itself. One file for Linux, one for Windows and macOS.
#pragma once

#include <QtCore/QString>
#include <QtCore/QStringList>

class QQmlEngine;

namespace asya_drive::platform {

// The folders QML modules may come from, before each is judged.
QStringList module_folders(const QQmlEngine& engine);

// Whether what `user_can_change` says counts.
bool judging_writable();

// Whether the user running the window could change what `path` holds, or replace it.
bool user_can_change(const QString& path);

} // namespace asya_drive::platform
