// SPDX-License-Identifier: GPL-3.0-or-later
//
// Windows' and macOS' part of `window_platform.h`. Neither has launch ids; what both do is in Qt's public API, and what
// each does to the window's frame in `window_frame_windows.cpp` and `window_frame_macos.mm`.
#include "asya-drive/cpp/window_frame.h"
#include "asya-drive/cpp/window_platform.h"
#include "asya-drive/cpp/window_system.h"

#include "asya-drive/src/bridge/window_system.cxx.h"

#include <QtGui/QGuiApplication>
#include <QtGui/QSessionManager>
#include <QtGui/QWindow>

namespace asya_drive {

void forget_launch_environment() { }

void give_startup_id(rust::Str, std::uint32_t) { }

// Our own bar is all there is: the user cannot choose another (DESIGN §4.6).
bool desktop_draws_title_bars()
{
    return false;
}

bool composited()
{
    return true;
}

namespace platform {

Platform kind()
{
    return Platform::Other;
}

void attached(QWindow* window)
{
    if (window != nullptr)
        dress(window);
    // The user logs out or shuts the computer down: the program may be ended before the event loop returns.
    QObject::connect(qGuiApp, &QGuiApplication::commitDataRequest, qGuiApp,
                     [](QSessionManager&) { session_ends(); }, Qt::DirectConnection);
}

bool activate(QWindow*, const QByteArray&)
{
    return false;
}

// On Windows the start that asks has the focus from the user and has let this program take it.
Shown bring_forward(QWindow* window, const QByteArray&, const QByteArray&, const QByteArray&)
{
    window->raise();
    window->requestActivate();
    return Shown::Raised;
}

} // namespace platform

} // namespace asya_drive
