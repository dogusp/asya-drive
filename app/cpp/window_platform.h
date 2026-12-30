// SPDX-License-Identifier: GPL-3.0-or-later
//
// What `window_system.cpp` leaves to the window system: one file for Linux (`window_platform_linux.cpp`: Wayland and
// X11), one for Windows and macOS (`window_platform_system.cpp`). On the Qt thread only.
#pragma once

#include <QtCore/QByteArray>
#include <QtGui/QWindow>

namespace asya_drive {

enum class Platform : ::std::uint8_t;
enum class Shown : ::std::uint8_t;

namespace platform {

// The window system Qt runs on.
Platform kind();

// The window is there; `window` is null when the engine loaded none.
void attached(QWindow* window);

// Activates `window` with the launch token `token`; whether it did.
bool activate(QWindow* window, const QByteArray& token);

// Brings `window`, which is shown and not minimised, to the front for another start, with what that start passed on, and
// asks for the focus.
Shown bring_forward(QWindow* window, const QByteArray& token, const QByteArray& startup_id,
                    const QByteArray& remove_message);

} // namespace platform

} // namespace asya_drive
