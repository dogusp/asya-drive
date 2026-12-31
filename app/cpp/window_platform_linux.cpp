// SPDX-License-Identifier: GPL-3.0-or-later
//
// Wayland's and X11's part of `window_platform.h`.
#include "asya-drive/cpp/window_platform.h"
#include "asya-drive/cpp/window_system.h"

#include "asya-drive/src/bridge/window_system.cxx.h"

#include <QtCore/QtEnvironmentVariables>
#include <QtGui/QGuiApplication>
#include <QtGui/QPlatformSurfaceEvent>
#include <QtGui/QScreen>
#include <QtGui/QWindow>
#include <QtGui/qguiapplication_platform.h>

#include <qpa/qplatformnativeinterface.h>

#include <algorithm>
#include <cstdlib>
#include <cstring>
#include <string>
#include <utility>

// The window speaks both window systems itself (DESIGN §4.1): a Qt built without either would
// build a window that silently cannot be raised there, so it does not build at all.
#if !QT_CONFIG(wayland)
#error "Asya Drive needs a Qt Gui built with Wayland support (QT_CONFIG(wayland))"
#endif
#if !QT_CONFIG(xcb)
#error "Asya Drive needs a Qt Gui built with X11 support (QT_CONFIG(xcb))"
#endif

#include <wayland-client.h>
#include <xcb/xcb.h>

#include "xdg-activation-v1-client-protocol.h"

namespace asya_drive {

namespace {

QPlatformNativeInterface* native()
{
    return QGuiApplication::platformNativeInterface();
}

// The platform plugin's own name: "wayland" (or "wayland-egl" and the like) and "xcb".
bool is_wayland()
{
    return QGuiApplication::platformName().startsWith(QLatin1String("wayland"));
}

bool is_x11()
{
    return QGuiApplication::platformName() == QLatin1String("xcb");
}

// --- Wayland --------------------------------------------------------------------------------

void registry_global(void* data, wl_registry* registry, std::uint32_t name,
                     const char* interface, std::uint32_t)
{
    auto* activation = static_cast<xdg_activation_v1**>(data);
    if (*activation == nullptr && std::strcmp(interface, xdg_activation_v1_interface.name) == 0) {
        *activation = static_cast<xdg_activation_v1*>(
            wl_registry_bind(registry, name, &xdg_activation_v1_interface, 1));
    }
}

void registry_global_remove(void*, wl_registry*, std::uint32_t) { }

const wl_registry_listener registry_listener = {
    registry_global,
    registry_global_remove,
};

void decoration_global(void* data, wl_registry*, std::uint32_t, const char* interface,
                       std::uint32_t)
{
    if (std::strcmp(interface, "zxdg_decoration_manager_v1") == 0)
        *static_cast<bool*>(data) = true;
}

const wl_registry_listener decoration_listener = {
    decoration_global,
    registry_global_remove,
};

// Whether the compositor has zxdg_decoration_manager_v1, asked on an event queue of its own.
bool wayland_draws_title_bars()
{
    auto* wayland = qGuiApp->nativeInterface<QNativeInterface::QWaylandApplication>();
    wl_display* display = wayland != nullptr ? wayland->display() : nullptr;
    wl_event_queue* queue = display != nullptr ? wl_display_create_queue(display) : nullptr;
    if (queue == nullptr)
        return false;
    bool draws = false;
    if (auto* wrapper = static_cast<wl_display*>(wl_proxy_create_wrapper(display))) {
        wl_proxy_set_queue(reinterpret_cast<wl_proxy*>(wrapper), queue);
        if (wl_registry* registry = wl_display_get_registry(wrapper)) {
            wl_registry_add_listener(registry, &decoration_listener, &draws);
            if (wl_display_roundtrip_queue(display, queue) < 0)
                draws = false;
            wl_registry_destroy(registry);
        }
        wl_proxy_wrapper_destroy(wrapper);
    }
    wl_event_queue_destroy(queue);
    return draws;
}

// Activates `window` with `token` through xdg-activation-v1, bound for this one activation on
// an event queue of its own and released before returning. False when this is not Wayland, the
// compositor has no xdg-activation, or the window has no surface yet.
bool wayland_activate(QWindow* window, const QByteArray& token)
{
    if (!is_wayland() || window == nullptr || token.isEmpty())
        return false;
    auto* wayland = qGuiApp->nativeInterface<QNativeInterface::QWaylandApplication>();
    if (wayland == nullptr)
        return false;
    wl_display* display = wayland->display();
    auto* surface = static_cast<wl_surface*>(native()->nativeResourceForWindow("surface", window));
    if (display == nullptr || surface == nullptr)
        return false;
    wl_event_queue* queue = wl_display_create_queue(display);
    if (queue == nullptr)
        return false;
    bool activated = false;
    if (auto* wrapper = static_cast<wl_display*>(wl_proxy_create_wrapper(display))) {
        wl_proxy_set_queue(reinterpret_cast<wl_proxy*>(wrapper), queue);
        if (wl_registry* registry = wl_display_get_registry(wrapper)) {
            xdg_activation_v1* activation = nullptr;
            wl_registry_add_listener(registry, &registry_listener, &activation);
            if (wl_display_roundtrip_queue(display, queue) >= 0 && activation != nullptr) {
                xdg_activation_v1_activate(activation, token.constData(), surface);
                activated = true;
            }
            if (activation != nullptr)
                xdg_activation_v1_destroy(activation);
            wl_registry_destroy(registry);
            wl_display_flush(display);
        }
        wl_proxy_wrapper_destroy(wrapper);
    }
    wl_event_queue_destroy(queue);
    return activated;
}

// --- X11 ------------------------------------------------------------------------------------

// Hands `time` to Qt's xcb plugin as the time of the last user action, so the window's first
// activation carries its launcher's time rather than the last event's. Qt only ever moves these
// times forward. Used only for the window's own launch.
void give_user_time(std::uint32_t time)
{
    QScreen* screen = QGuiApplication::primaryScreen();
    if (time == 0 || screen == nullptr)
        return;
    using SetTime = void (*)(QScreen*, xcb_timestamp_t);
    for (const char* name : { "setapptime", "setappusertime" }) {
        if (auto function = native()->nativeResourceFunctionForScreen(name))
            // Through `void*`, as Qt's own users do: the function was stored under a generic type.
            reinterpret_cast<SetTime>(reinterpret_cast<void*>(function))(screen, time);
    }
}

xcb_atom_t intern(xcb_connection_t* connection, const char* name)
{
    const auto cookie =
        xcb_intern_atom(connection, 0, static_cast<std::uint16_t>(std::strlen(name)), name);
    xcb_intern_atom_reply_t* reply = xcb_intern_atom_reply(connection, cookie, nullptr);
    if (reply == nullptr)
        return XCB_ATOM_NONE;
    const xcb_atom_t atom = reply->atom;
    std::free(reply);
    return atom;
}

// Sends a startup-notification message to the root window of `window`'s screen, in the
// specification's 20-byte pieces, the first as _NET_STARTUP_INFO_BEGIN and the rest as
// _NET_STARTUP_INFO, the last one holding the terminating NUL.
void send_startup_message(QWindow* window, const QByteArray& message)
{
    auto* x11 = qGuiApp->nativeInterface<QNativeInterface::QX11Application>();
    if (x11 == nullptr || window == nullptr || message.isEmpty())
        return;
    xcb_connection_t* connection = x11->connection();
    auto root = static_cast<xcb_window_t>(reinterpret_cast<quintptr>(
        native()->nativeResourceForScreen("rootwindow", window->screen())));
    if (connection == nullptr || root == XCB_WINDOW_NONE)
        return;
    const xcb_atom_t begin = intern(connection, "_NET_STARTUP_INFO_BEGIN");
    const xcb_atom_t more = intern(connection, "_NET_STARTUP_INFO");
    if (begin == XCB_ATOM_NONE || more == XCB_ATOM_NONE)
        return;
    QByteArray data = message;
    data.append('\0');
    xcb_client_message_event_t event = {};
    event.response_type = XCB_CLIENT_MESSAGE;
    event.format = 8;
    event.window = static_cast<xcb_window_t>(window->winId());
    event.type = begin;
    constexpr qsizetype piece = 20;
    for (qsizetype sent = 0; sent < data.size(); sent += piece) {
        std::memset(event.data.data8, 0, sizeof(event.data.data8));
        std::memcpy(event.data.data8, data.constData() + sent,
                    static_cast<std::size_t>(std::min(piece, data.size() - sent)));
        xcb_send_event(connection, 0, root, XCB_EVENT_MASK_PROPERTY_CHANGE,
                       reinterpret_cast<const char*>(&event));
        event.type = more;
    }
    xcb_flush(connection);
}

// Puts the launch's startup id on the first top-level window as _NET_STARTUP_ID the moment its
// X window exists (QPlatformSurfaceEvent::SurfaceCreated, sent before the window is mapped),
// then stops watching. An application-wide event filter, installed before the QML engine creates
// the window.
class StartupIdMarker final : public QObject {
public:
    StartupIdMarker(QByteArray startup_id, QObject* parent)
        : QObject(parent)
        , m_startup_id(std::move(startup_id))
    {
    }

    bool eventFilter(QObject* watched, QEvent* event) override
    {
        if (event->type() != QEvent::PlatformSurface)
            return false;
        auto* window = qobject_cast<QWindow*>(watched);
        auto* surface = static_cast<QPlatformSurfaceEvent*>(event);
        if (window == nullptr || !window->isTopLevel()
            || surface->surfaceEventType() != QPlatformSurfaceEvent::SurfaceCreated)
            return false;
        mark(window);
        qGuiApp->removeEventFilter(this);
        deleteLater();
        return false;
    }

private:
    void mark(QWindow* window) const
    {
        auto* x11 = qGuiApp->nativeInterface<QNativeInterface::QX11Application>();
        xcb_connection_t* connection = x11 != nullptr ? x11->connection() : nullptr;
        if (connection == nullptr)
            return;
        const xcb_atom_t property = intern(connection, "_NET_STARTUP_ID");
        const xcb_atom_t utf8 = intern(connection, "UTF8_STRING");
        if (property == XCB_ATOM_NONE || utf8 == XCB_ATOM_NONE)
            return;
        xcb_change_property(connection, XCB_PROP_MODE_REPLACE,
                            static_cast<xcb_window_t>(window->winId()), property, utf8, 8,
                            static_cast<std::uint32_t>(m_startup_id.size()),
                            m_startup_id.constData());
        xcb_flush(connection);
    }

    QByteArray m_startup_id;
};

} // namespace

void forget_launch_environment()
{
    qunsetenv("XDG_ACTIVATION_TOKEN");
    qunsetenv("DESKTOP_STARTUP_ID");
}

void give_startup_id(rust::Str startup_id, std::uint32_t time)
{
    if (!is_x11() || startup_id.empty())
        return;
    give_user_time(time);
    using SetStartupId = void (*)(const char*);
    if (auto function = native()->nativeResourceFunctionForIntegration("setstartupid")) {
        const std::string id(startup_id.data(), startup_id.size());
        reinterpret_cast<SetStartupId>(reinterpret_cast<void*>(function))(id.c_str());
    }
    // Deletes itself once it has marked the first top-level window.
    qGuiApp->installEventFilter(new StartupIdMarker(
        QByteArray(startup_id.data(), static_cast<qsizetype>(startup_id.size())), qGuiApp));
}

bool desktop_draws_title_bars()
{
    return is_x11() || (is_wayland() && wayland_draws_title_bars());
}

// The window draws its frame here.
std::int32_t system_frame()
{
    return 0;
}

std::int32_t system_frame_growth()
{
    return 0;
}

bool title_double_clicked()
{
    return false;
}

bool composited()
{
    if (!is_x11())
        return true;
    auto* x11 = qGuiApp->nativeInterface<QNativeInterface::QX11Application>();
    xcb_connection_t* connection = x11 != nullptr ? x11->connection() : nullptr;
    if (connection == nullptr)
        return false;
    const auto screen =
        reinterpret_cast<quintptr>(native()->nativeResourceForIntegration("x11screen"));
    const QByteArray name = "_NET_WM_CM_S" + QByteArray::number(static_cast<qulonglong>(screen));
    const xcb_atom_t selection = intern(connection, name.constData());
    if (selection == XCB_ATOM_NONE)
        return false;
    xcb_get_selection_owner_reply_t* reply = xcb_get_selection_owner_reply(
        connection, xcb_get_selection_owner(connection, selection), nullptr);
    const bool owned = reply != nullptr && reply->owner != XCB_WINDOW_NONE;
    std::free(reply);
    return owned;
}

namespace platform {

Platform kind()
{
    return is_wayland() ? Platform::Wayland : is_x11() ? Platform::X11 : Platform::Other;
}

void attached(QWindow*) { }

bool activate(QWindow* window, const QByteArray& token)
{
    return wayland_activate(window, token);
}

// - Wayland: activated with the token the start passed on; without one, Qt asks the compositor
//   for a token of its own, which brings the window forward only where the compositor allows it
//   (GNOME then says "Asya Drive is ready", Plasma brings it forward or highlights the task);
// - X11: raised and activated with Qt's own last user time, and the start's startup sequence
//   ended with `remove_message`;
// - elsewhere: raised and activated as Qt can.
Shown bring_forward(QWindow* window, const QByteArray& token, const QByteArray& startup_id,
                    const QByteArray& remove_message)
{
    if (is_wayland()) {
        if (wayland_activate(window, token))
            return Shown::WithToken;
        window->requestActivate();
        return Shown::WithoutToken;
    }
    window->raise();
    window->requestActivate();
    if (!is_x11())
        return Shown::Raised;
    if (startup_id.isEmpty())
        return Shown::OnX11;
    send_startup_message(window, remove_message);
    return Shown::OnX11SequenceEnded;
}

} // namespace platform

} // namespace asya_drive
