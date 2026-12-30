// SPDX-License-Identifier: GPL-3.0-or-later
//
// The system's own dialogs for files and folders on Windows and macOS (`file_chooser.cpp`), as Qt Quick's own dialogs
// open them: through the platform theme's helper. That is Qt's semi-private API (QPA), so the program is built against
// the Qt it runs with, which is part of its package there. On Linux the FileChooser portal is asked instead.
#pragma once

#include <cstdint>

#include "rust/cxx.h"

namespace asya_drive {

struct ChooserQuestion;

// From any thread: queues opening a chooser on the Qt thread. Its end is told to Rust (chooser_ended), once. False, and
// nothing is told, without an application.
bool post_chooser(ChooserQuestion question);

// From any thread: queues closing the chooser with this number, if it is still open. Nothing is told of it.
void post_close_chooser(std::uint32_t id);

} // namespace asya_drive
