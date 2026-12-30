// SPDX-License-Identifier: GPL-3.0-or-later
#include "asya-drive/cpp/own_qt.h"

#include <QtCore/QtEnvironmentVariables>

namespace asya_drive {

// Through Qt: on Windows it reads the C library's copy of the environment, which Rust's standard library doesn't change.
void forget_foreign_places()
{
    // Folders of plugins and QML modules.
    qunsetenv("QT_PLUGIN_PATH");
    qunsetenv("QT_QPA_PLATFORM_PLUGIN_PATH");
    qunsetenv("QML_IMPORT_PATH");
    qunsetenv("QML2_IMPORT_PATH");
    qunsetenv("QML_PLUGIN_PATH");
    // Files that are loaded for the graphics.
    qunsetenv("QT_OPENGL_DLL");
    qunsetenv("QT_VULKAN_LIB");
}

} // namespace asya_drive
