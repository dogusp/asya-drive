// SPDX-License-Identifier: GPL-3.0-or-later
//
// Windows 11 shows its snap layouts over the maximise button of a window, and finds that button by asking the window
// what lies under the pointer: the answer has to be HTMAXBUTTON
// (https://learn.microsoft.com/windows/apps/desktop/modernize/ui/apply-snap-layout-menu). The button stays ours. As
// Windows takes it for a part of the frame from then on, it sends the messages of the frame for it and none that Qt
// would make a hover or a click of, so those are told here.
//
// Snapping itself needs the styles of a window that can be sized and maximised, which Qt does not give a window without
// a frame. Qt answers WM_NCCALCSIZE for such a window with no frame at all, so they draw nothing.
//
// Windows 10 has no snap layouts, and nothing of this is done there.
#include "asya-drive/cpp/window_frame.h"
#include "asya-drive/cpp/window_system.h"

#include "asya-drive/src/bridge/window_frame.cxx.h"

#include <QtCore/QAbstractNativeEventFilter>
#include <QtCore/QCoreApplication>
#include <QtCore/QMetaObject>
#include <QtCore/QOperatingSystemVersion>
#include <QtCore/QPointer>
#include <QtQuick/QQuickItem>
#include <QtQuick/QQuickWindow>

#include <qt_windows.h>

#include <dwmapi.h>
#include <windowsx.h>

namespace asya_drive {

namespace {

constexpr LONG_PTR SNAPPING = WS_THICKFRAME | WS_MAXIMIZEBOX | WS_MINIMIZEBOX | WS_SYSMENU;

// DWMWA_BORDER_COLOR and DWMWA_COLOR_NONE, by number: an SDK older than Windows 11's does not name them.
constexpr DWORD BORDER_COLOUR = 34;
constexpr COLORREF NO_COLOUR = 0xFFFFFFFE;

// The item of that name among all that is drawn below `item`. Not `findChild`: what a window's QML has in it belongs to the
// window and not to its content item, which only shows it.
QQuickItem* shown_as(const QQuickItem* item, const QString& name)
{
    for (QQuickItem* const child : item->childItems()) {
        if (child->objectName() == name)
            return child;
        if (QQuickItem* const found = shown_as(child, name))
            return found;
    }
    return nullptr;
}

// Watches the messages of one window, and goes with it.
class Frame final : public QObject, public QAbstractNativeEventFilter {
public:
    explicit Frame(QQuickWindow* window)
        : QObject(window)
        , m_window(window)
        , m_native(reinterpret_cast<HWND>(window->winId()))
    {
        QCoreApplication::instance()->installNativeEventFilter(this);
        // Our own line is the border.
        DwmSetWindowAttribute(m_native, BORDER_COLOUR, &NO_COLOUR, sizeof(NO_COLOUR));
        // The styles are added as the change is announced, below, now and whenever Qt sets its own.
        SetWindowLongPtrW(m_native, GWL_STYLE, GetWindowLongPtrW(m_native, GWL_STYLE));
        SetWindowPos(m_native, nullptr, 0, 0, 0, 0,
                     SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
    }

    // A posted message comes here from Qt's event dispatcher, where there is no `result`, a sent one from the window.
    bool nativeEventFilter(const QByteArray&, void* data, qintptr* result) override
    {
        const MSG& message = *static_cast<const MSG*>(data);
        if (message.hwnd != m_native)
            return false;
        switch (message.message) {
        case WM_STYLECHANGING:
            if (static_cast<int>(message.wParam) == GWL_STYLE)
                reinterpret_cast<STYLESTRUCT*>(message.lParam)->styleNew |= DWORD(SNAPPING);
            return false;
        case WM_NCHITTEST:
            if (result == nullptr || !is_over_the_button(message.lParam))
                return false;
            *result = HTMAXBUTTON;
            return true;
        case WM_NCMOUSEMOVE:
            hears(message.wParam == HTMAXBUTTON ? FrameEvent::Over : FrameEvent::Away);
            if (message.wParam == HTMAXBUTTON)
                tell_when_it_leaves();
            return false;
        case WM_NCMOUSELEAVE:
            m_tracked = false;
            hears(FrameEvent::Away);
            return false;
        // Not passed on: Windows would hold the pointer and draw a button of its own.
        case WM_NCLBUTTONDOWN:
        case WM_NCLBUTTONDBLCLK:
            if (message.wParam != HTMAXBUTTON)
                return false;
            hears(FrameEvent::Press);
            return true;
        case WM_NCLBUTTONUP:
            if (message.wParam != HTMAXBUTTON)
                return false;
            hears(FrameEvent::Release);
            return true;
        default:
            return false;
        }
    }

private:
    // Whether a point of the screen, in its own pixels, is on the button.
    bool is_over_the_button(LPARAM place)
    {
        if (m_maximise.isNull())
            m_maximise = shown_as(m_window->contentItem(), QStringLiteral("maximise"));
        if (m_maximise.isNull() || !m_maximise->isVisible() || !m_maximise->isEnabled())
            return false;
        POINT point{GET_X_LPARAM(place), GET_Y_LPARAM(place)};
        if (!ScreenToClient(m_native, &point))
            return false;
        const QPointF in_window = QPointF(point.x, point.y) / m_window->devicePixelRatio();
        return m_maximise->contains(m_maximise->mapFromScene(in_window));
    }

    // Windows says once that the pointer left the frame, when it was asked to.
    void tell_when_it_leaves()
    {
        if (m_tracked)
            return;
        TRACKMOUSEEVENT question{};
        question.cbSize = sizeof(question);
        question.dwFlags = TME_LEAVE | TME_NONCLIENT;
        question.hwndTrack = m_native;
        m_tracked = TrackMouseEvent(&question) != FALSE;
    }

    void hears(FrameEvent event)
    {
        m_button = frame_button_after(m_button, event);
        if (m_maximise.isNull())
            return;
        m_maximise->setProperty("systemOver", m_button.over);
        m_maximise->setProperty("systemDown", m_button.down);
        // Not from inside the message: the window changes its size by it.
        if (m_button.clicked)
            QMetaObject::invokeMethod(m_maximise.data(), "click", Qt::QueuedConnection);
    }

    QQuickWindow* m_window;
    HWND m_native;
    QPointer<QQuickItem> m_maximise;
    FrameButton m_button{false, false, false};
    bool m_tracked = false;
};

} // namespace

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

void platform::dress(QWindow* window)
{
    auto* quick = qobject_cast<QQuickWindow*>(window);
    if (quick == nullptr || quick->handle() == nullptr
        || QOperatingSystemVersion::current() < QOperatingSystemVersion::Windows11)
        return;
    new Frame(quick);
}

} // namespace asya_drive
