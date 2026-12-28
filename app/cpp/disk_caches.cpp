// SPDX-License-Identifier: GPL-3.0-or-later
#include "asya-drive/cpp/disk_caches.h"

#include <QtCore/QByteArrayView>
#include <QtCore/QtEnvironmentVariables>

namespace asya_drive {

void disable_qt_disk_caches()
{
    qputenv("QT_DISABLE_SHADER_DISK_CACHE", "1");
    qputenv("QML_DISABLE_DISK_CACHE", "1");
}

} // namespace asya_drive
