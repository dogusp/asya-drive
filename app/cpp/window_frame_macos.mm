// SPDX-License-Identifier: GPL-3.0-or-later
//
// A Mac's window has the system's own three buttons at its left, over our title bar (DESIGN §4.6). The window is an
// ordinary one with a title bar that is see-through and lies over the content: Qt makes it so for the two flags of
// `system_frame`, and AppKit then does everything the frame does, full screen, tiling, resizing, shadow and corners
// among it.
//
// The buttons are never moved by hand, which AppKit undoes whenever it lays the title bar out. An empty toolbar in the
// compact style makes the title bar higher and has AppKit put them in its middle; where they are then is measured, and
// our bar takes that height. In full screen AppKit would show the toolbar over the content, so it is taken off there.
//
// Compiled without automatic reference counting, as all C++ here.
#include "asya-drive/cpp/window_frame.h"
#include "asya-drive/cpp/window_system.h"

#include "asya-drive/src/bridge/window_frame.cxx.h"

#include <QtCore/QPointer>
#include <QtCore/QtVersionChecks>

#import <AppKit/AppKit.h>

#if QT_VERSION < QT_VERSION_CHECK(6, 9, 0)
#error "the window needs Qt 6.9 on macOS: Qt::ExpandedClientAreaHint"
#endif
#if __has_feature(objc_arc)
#error "this file releases what it makes itself"
#endif

namespace asya_drive {

namespace {

// The window `dress` was given.
QPointer<QWindow>& dressed()
{
    static QPointer<QWindow> window;
    return window;
}

// Null once the window is gone.
NSWindow* native()
{
    const QWindow* window = dressed();
    if (window == nullptr || window->handle() == nullptr)
        return nil;
    return reinterpret_cast<NSView*>(window->winId()).window;
}

// `Main.qml` has these two properties.
void leave_room(const FrameRoom& room)
{
    if (QWindow* window = dressed()) {
        window->setProperty("systemButtons", room.before);
        window->setProperty("systemBar", room.height);
    }
}

FrameRoom& measured()
{
    static FrameRoom room{0, 0};
    return room;
}

void measure(NSWindow* window)
{
    [window layoutIfNeeded];
    NSButton* last = [window standardWindowButton:NSWindowZoomButton];
    // Without the button nothing is known of its place, which `frame_room` takes as such.
    const NSRect place = last == nil ? NSZeroRect : [last convertRect:last.bounds toView:nil];
    measured() = frame_room(NSMaxX(place), last == nil ? 0 : NSHeight(window.frame) - NSMidY(place));
    leave_room(measured());
}

void put_toolbar_on(NSWindow* window)
{
    const NSRect frame = window.frame;
    NSToolbar* toolbar = [[NSToolbar alloc] initWithIdentifier:@"AsyaDriveTitleBar"];
    toolbar.allowsUserCustomization = NO;
    window.toolbar = toolbar;
    [toolbar release];
    // AppKit may make the window higher by the toolbar: its size is the user's.
    if (!NSEqualRects(frame, window.frame))
        [window setFrame:frame display:YES];
    measure(window);
}

void hear(NSNotificationName name, NSWindow* window, void (^what)(NSWindow*))
{
    [NSNotificationCenter.defaultCenter addObserverForName:name
                                                    object:window
                                                     queue:nil
                                                usingBlock:^(NSNotification* told) {
                                                    what(static_cast<NSWindow*>(told.object));
                                                }];
}

} // namespace

std::int32_t system_frame()
{
    return static_cast<std::int32_t>(
        (Qt::Window | Qt::ExpandedClientAreaHint | Qt::NoTitleBarBackgroundHint).toInt());
}

// As `QCocoaWindow::initialize` counts it.
std::int32_t system_frame_growth()
{
    constexpr NSWindowStyleMask ordinary = NSWindowStyleMaskTitled | NSWindowStyleMaskClosable
        | NSWindowStyleMaskMiniaturizable | NSWindowStyleMaskResizable;
    const NSRect content = NSMakeRect(0, 0, 640, 480);
    const NSRect whole = [NSWindow frameRectForContentRect:content styleMask:ordinary];
    return static_cast<std::int32_t>(NSHeight(whole) - NSHeight(content));
}

// What the user chose in System Settings › Desktop & Dock for a double click on a title bar.
bool title_double_clicked()
{
    @autoreleasepool {
        NSWindow* window = native();
        if (window == nil)
            return false;
        if (window.styleMask & NSWindowStyleMaskFullScreen)
            return true;
        NSString* action = [NSUserDefaults.standardUserDefaults stringForKey:@"AppleActionOnDoubleClick"];
        if ([action isEqualToString:@"None"])
            return true;
        if ([action isEqualToString:@"Minimize"])
            [window performMiniaturize:nil];
        else
            [window performZoom:nil];
        return true;
    }
}

void platform::dress(QWindow* window)
{
    @autoreleasepool {
        dressed() = window;
        NSWindow* native_window = native();
        if (native_window == nil)
            return;
        // Our bar says the name; the system keeps it for Mission Control, the Dock and VoiceOver.
        native_window.titleVisibility = NSWindowTitleHidden;
        native_window.toolbarStyle = NSWindowToolbarStyleUnifiedCompact;
        native_window.titlebarSeparatorStyle = NSTitlebarSeparatorStyleNone;
        if (native_window.styleMask & NSWindowStyleMaskFullScreen)
            measured() = frame_room(0, 0);
        else
            put_toolbar_on(native_window);

        hear(NSWindowWillEnterFullScreenNotification, native_window, ^(NSWindow* told) {
            told.toolbar = nil;
            leave_room(FrameRoom{0, measured().height});
        });
        // The buttons come back while the window still shrinks.
        hear(NSWindowWillExitFullScreenNotification, native_window, ^(NSWindow*) {
            leave_room(measured());
        });
        hear(NSWindowDidExitFullScreenNotification, native_window, ^(NSWindow* told) {
            put_toolbar_on(told);
        });
    }
}

} // namespace asya_drive
