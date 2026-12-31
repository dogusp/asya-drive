// SPDX-License-Identifier: GPL-3.0-or-later
//
// The system's part of the window's frame (DESIGN §4.6, "Windows and macOS"): `window_frame_windows.cpp` and
// `window_frame_macos.mm`. On the Qt thread only. Linux has none; there the window's frame is all our own.
#pragma once

#include <QtGui/QWindow>

namespace asya_drive::platform {

// The window is loaded and has its native window: the system's part of the frame is put on.
void dress(QWindow* window);

} // namespace asya_drive::platform
