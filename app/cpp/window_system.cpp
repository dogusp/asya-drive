// SPDX-License-Identifier: GPL-3.0-or-later
#include "asya-drive/cpp/window_system.h"

#include "asya-drive/cpp/window_platform.h"

#include "asya-drive/src/bridge/window_system.cxx.h"

#include <QtCore/QByteArray>
#include <QtCore/QCoreApplication>
#include <QtCore/QLoggingCategory>
#include <QtCore/QMetaObject>
#include <QtCore/QPointer>
#include <QtCore/QTimer>
#include <QtGui/QGuiApplication>
#include <QtGui/QScreen>
#include <QtGui/QWindow>
#include <QtQml/QQmlApplicationEngine>

#include <chrono>

namespace asya_drive {

namespace {

// What the window did with its own launch token, in the window's log (info and above). What it
// does for other starts is logged by Rust (window_shown), which spaces those lines out.
Q_LOGGING_CATEGORY(window_category, "asya-drive.window", QtInfoMsg)

// The window `attach_window` found. Read and written on the Qt thread only.
QPointer<QWindow>& attached()
{
    static QPointer<QWindow> window;
    return window;
}

QByteArray bytes(rust::Str text)
{
    return QByteArray(text.data(), static_cast<qsizetype>(text.size()));
}

QByteArray bytes(const rust::String& text)
{
    return QByteArray(text.data(), static_cast<qsizetype>(text.size()));
}

// --- Showing the window ---------------------------------------------------------------------

// Shows the attached window again for another start and asks for the focus, on the Qt thread. A minimised one is no
// longer (a Wayland client cannot do this itself; the compositor does it when it activates the window).
void show_window(const QByteArray& token, const QByteArray& startup_id,
                 const QByteArray& remove_message)
{
    QWindow* window = attached();
    if (window == nullptr)
        return;
    if (window->windowStates() & Qt::WindowMinimized)
        window->setWindowStates(window->windowStates() & ~Qt::WindowMinimized);
    if (!window->isVisible())
        window->show();
    window_shown(platform::bring_forward(window, token, startup_id, remove_message));
}

// On the Qt thread: shows the window for the other starts that asked, or comes back when Rust
// says the next showing may happen (it limits how often). Requests that arrive while this waits
// are merged into the one it will take.
void show_when_due()
{
    ShowRequest request;
    switch (take_show_request(request)) {
    case ShowStep::Show:
        show_window(bytes(request.token), bytes(request.startup_id),
                    bytes(request.remove_message));
        return;
    case ShowStep::Wait:
        // Ends with the application, which `qGuiApp` stands for.
        QTimer::singleShot(std::chrono::milliseconds(request.wait), Qt::PreciseTimer, qGuiApp,
                           show_when_due);
        return;
    case ShowStep::Nothing:
        return;
    }
}

bool size_of(const QScreen* screen, std::int32_t& width, std::int32_t& height)
{
    if (screen == nullptr)
        return false;
    const QSize size = screen->availableSize();
    // Qt's placeholder screen, while a Wayland compositor has no output (as when Qt reconnects
    // to one that restarted), has an empty area: no screen to fit the window to.
    if (size.isEmpty())
        return false;
    width = size.width();
    height = size.height();
    return true;
}

} // namespace

void attach_window(QQmlEngine& engine)
{
    platform_known(platform::kind());
    auto* application = qobject_cast<QQmlApplicationEngine*>(&engine);
    if (application == nullptr)
        return;
    for (QObject* object : application->rootObjects()) {
        if (auto* window = qobject_cast<QWindow*>(object)) {
            attached() = window;
            break;
        }
    }
    platform::attached(attached());
    // Emitted when the user closes the window, before the event loop ends.
    QObject::connect(qGuiApp, &QGuiApplication::lastWindowClosed, qGuiApp,
                     [] { window_closed(); });
}

void activate_shown_window(rust::Str token)
{
    if (token.empty())
        return;
    if (platform::activate(attached(), bytes(token)))
        qCInfo(window_category, "shown with the launch token it was started with");
}

void post_show_window()
{
    QCoreApplication* application = QCoreApplication::instance();
    if (application == nullptr)
        return;
    QMetaObject::invokeMethod(application, show_when_due, Qt::QueuedConnection);
}

void alert_window()
{
    if (QWindow* window = attached(); window != nullptr && !window->isActive())
        window->alert(0);
}

void post_quit()
{
    if (QCoreApplication* application = QCoreApplication::instance())
        QMetaObject::invokeMethod(application, &QCoreApplication::quit, Qt::QueuedConnection);
}

bool largest_available_size(std::int32_t& width, std::int32_t& height)
{
    const QScreen* largest = nullptr;
    qint64 largest_area = -1;
    for (const QScreen* screen : QGuiApplication::screens()) {
        const QSize size = screen->availableSize();
        const qint64 area = qint64(size.width()) * qint64(size.height());
        if (area > largest_area) {
            largest = screen;
            largest_area = area;
        }
    }
    return size_of(largest, width, height);
}

bool window_screen_available_size(std::int32_t& width, std::int32_t& height)
{
    QWindow* window = attached();
    return window != nullptr && size_of(window->screen(), width, height);
}

} // namespace asya_drive
