// SPDX-License-Identifier: GPL-3.0-or-later
#include "asya-drive/cpp/test_objects.h"

#include <QtCore/QCoreApplication>

namespace asya_drive {

std::unique_ptr<::DaemonStatus> new_daemon_status()
{
    return std::make_unique<::DaemonStatus>();
}

std::unique_ptr<::Accounts> new_accounts()
{
    return std::make_unique<::Accounts>();
}

std::unique_ptr<::RowList> new_row_list()
{
    return std::make_unique<::RowList>();
}

void process_events()
{
    QCoreApplication::processEvents();
}

} // namespace asya_drive
