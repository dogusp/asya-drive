// The window: its title bar and frame (DESIGN §4.6), one page at a time, picked by what the Rust side knows
// about the daemon (DESIGN §4, §4.5) and, while it runs, about the accounts (§15).
import QtQuick
import io.github.dogusp.AsyaDrive

Window {
    id: window

    // What the window shows, with the shape of DaemonStatus: `phase`, `appVersion`,
    // `daemonVersion`, `problem`, `body`, `busy` and `startAgain()`. App.qml gives it the real
    // link; tests give it a stand-in. The bindings below read it with `?.`: when the window closes,
    // its status can be destroyed first.
    required property QtObject status

    // The size and state the window opens with, with the shape of WindowMemory: `width`,
    // `height`, `maximized`, `report(width, height, visibility)`, which hears every change, and
    // `screenChanged()`, after which `width` and `height` may change, `shown()`, once, after the
    // first frame, and the title bar's and the sidebar's part (see WindowMemory). App.qml gives the
    // real one (DESIGN §4.1: remembered, fitted to the screen); without one the window opens at its
    // default size and nothing is remembered.
    property QtObject memory: null

    // The accounts and everything shown about them, with the shape of Accounts. App.qml gives the
    // real ones; without them the window shows no more than that it connects.
    property QtObject accounts: null

    title: "Asya Drive"
    width: memory?.width ?? Theme.windowWidth
    height: memory?.height ?? Theme.windowHeight
    minimumWidth: Theme.windowMinWidth
    minimumHeight: Theme.windowMinHeight

    // ---- The frame (DESIGN §4.6) --------------------------------------------------------------

    // The window draws its title bar and frame itself, unless the user wants the desktop's.
    readonly property bool ownBar: !(memory?.desktopBar ?? false)
    // On a Mac the system draws the frame, with its own three buttons over our title bar: the flags the
    // window has for that, 0 elsewhere.
    readonly property int systemFrame: memory?.systemFrame ?? 0
    // How far those buttons reach in from the left, and the height the title bar has them in the middle
    // with (0 for our own height): measured by `cpp/window_frame_macos.mm`, which alone writes them.
    property int systemButtons: 0
    property int systemBar: 0
    readonly property int barHeight: systemBar > 0 ? systemBar : Theme.titleArea
    // A maximised or full-screen window touches the screen's edges and has no frame.
    readonly property bool floating: ownBar && !systemFrame && visibility !== Window.Maximized
                                     && visibility !== Window.FullScreen
    readonly property int frameWidth: floating ? Theme.lineWidth : 0
    // Without a compositor see-through corners would show black.
    readonly property int corner: floating && (memory?.composited ?? true) ? Theme.radiusWindow : 0
    // Where the pages begin.
    readonly property int pageTop: frameWidth + barHeight
    // The page that shows, and the accounts' one while it does.
    readonly property alias page: page.item
    readonly property Item workspace: page.sourceComponent === workspaceComponent ? page.item : null
    readonly property alias titleBar: titleBar

    flags: systemFrame || (ownBar ? Qt.Window | Qt.FramelessWindowHint : Qt.Window)
    // See-through from the start, which a window cannot become later: the frame fills it. Not where the
    // system rounds the corners.
    color: systemFrame ? Theme.surface : Theme.none
    visibility: (memory?.maximized ?? false) ? Window.Maximized : Window.Windowed

    function reportSize() {
        window.memory?.report(window.width, window.height, window.visibility)
    }

    onWidthChanged: reportSize()
    onHeightChanged: reportSize()
    onVisibilityChanged: {
        reportSize()
        window.memory?.lookForCompositor?.()
    }
    onScreenChanged: window.memory?.screenChanged()

    // Once, after the first frame: sizes from then on are the user's (DESIGN §4.1). The
    // connection is dropped right after, so nothing runs per frame.
    property bool firstFrameShown: false
    Connections {
        target: window
        enabled: !window.firstFrameShown

        function onFrameSwapped() {
            window.firstFrameShown = true
            window.memory?.shown()
        }
    }

    // The daemon keeps notifications about what the user looks at to itself (DESIGN §4.5).
    onActiveChanged: {
        window.memory?.lookForCompositor?.()
        window.accounts?.setFocused(window.active)
        if (window.active)
            activation.restart()
    }
    onAccountsChanged: window.accounts?.setFocused(window.active)

    // Just activated: keys typed for another window must not confirm a dialog (DESIGN §12.14).
    Timer {
        id: activation

        interval: Theme.keyGuard
    }

    // The accounts are followed from the start; if the window's background thread could not
    // start then, it can by the time the daemon answers.
    Connections {
        target: window.status

        function onPhaseChanged() {
            if (window.status.phase === DaemonStatus.Running)
                window.accounts?.start()
        }
    }

    // Light, dark or as the desktop is: what the user chose in Settings, on every page.
    Binding {
        target: Theme
        property: "choice"
        value: window.accounts?.appearance ?? Theme.FollowSystem
        restoreMode: Binding.RestoreNone
    }

    Binding {
        target: Theme
        property: "windowCorner"
        value: Math.max(0, window.corner - window.frameWidth)
        restoreMode: Binding.RestoreNone
    }
    Binding {
        target: Theme
        property: "windowBand"
        value: window.floating ? Theme.resizeBand - window.frameWidth : 0
        restoreMode: Binding.RestoreNone
    }

    // Asya Drive quits, from here, the tray or the command line: the window goes with it (§4.5).
    Connections {
        target: window.accounts
        ignoreUnknownSignals: true

        function onQuitting() {
            window.close()
        }
    }

    // A name still being typed is saved.
    onClosing: window.accounts?.closing()

    // Closing the window never stops syncing (DESIGN §2).
    Shortcut {
        sequences: ["Ctrl+W", "Ctrl+Q"]
        context: Qt.ApplicationShortcut
        onActivated: window.close()
    }

    // The system's own buttons are no stops for Tab, so a Mac has its usual keys for them; Qt writes
    // Command as Ctrl and Control as Meta there.
    Shortcut {
        sequence: "Ctrl+M"
        enabled: window.systemFrame !== 0
        context: Qt.ApplicationShortcut
        onActivated: window.showMinimized()
    }
    Shortcut {
        sequence: "Meta+Ctrl+F"
        enabled: window.systemFrame !== 0
        context: Qt.ApplicationShortcut
        onActivated: {
            if (window.visibility === Window.FullScreen)
                window.showNormal()
            else
                window.showFullScreen()
        }
    }

    Rectangle {
        objectName: "frame"
        anchors.fill: parent
        color: Theme.surface
        radius: window.corner
        border.width: window.frameWidth
        border.color: Theme.lineStrong

        // Under the title bar, which draws no ground itself.
        Rectangle {
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.top: parent.top
            anchors.margins: window.frameWidth
            height: window.barHeight
            color: Theme.ground
            topLeftRadius: Theme.windowCorner
            topRightRadius: Theme.windowCorner

            Rectangle {
                anchors.left: parent.left
                anchors.right: parent.right
                anchors.bottom: parent.bottom
                height: Theme.lineWidth
                color: Theme.line
            }
        }
    }

    Loader {
        id: page

        anchors.fill: parent
        anchors.margins: window.frameWidth
        anchors.topMargin: window.pageTop
        focus: true
        sourceComponent: {
            switch (window.status?.phase) {
            case DaemonStatus.Running:
                // Until the accounts are read, the window still connects.
                switch (window.accounts?.screen ?? "loading") {
                case "loading": return connecting
                case "unavailable": return unavailable
                default: return workspaceComponent
                }
            case DaemonStatus.Stopped:
            case DaemonStatus.Starting: return stopped
            case DaemonStatus.NoBus: return noBus
            case DaemonStatus.NotAnswering: return notAnswering
            case DaemonStatus.NotOurService: return notOurService
            default: return connecting
            }
        }

        // Tab or Shift+Tab where focus has nowhere else to go, such as the only button of a
        // page: Qt leaves focus where it is, with the reason the page gave it, so the focus ring
        // would never show. Give focus again as Tab would have (DESIGN §4.3).
        Keys.onPressed: event => {
            if (event.key !== Qt.Key_Tab && event.key !== Qt.Key_Backtab)
                return
            // Ctrl+Tab and Alt+Tab are not focus keys, as in Qt's own focus handling.
            if (event.modifiers & (Qt.ControlModifier | Qt.AltModifier))
                return
            const forward = event.key === Qt.Key_Tab && !(event.modifiers & Qt.ShiftModifier)
            const current = window.activeFocusItem
            if (!current || current.nextItemInFocusChain(forward) !== current)
                return
            current.focus = false
            current.forceActiveFocus(forward ? Qt.TabFocusReason : Qt.BacktabFocusReason)
            event.accepted = true
        }

        // A new page fades in (DESIGN §13).
        onLoaded: fadeIn.restart()

        NumberAnimation {
            id: fadeIn

            target: page.item
            property: "opacity"
            from: 0
            to: 1
            duration: Theme.slow
            easing.type: Theme.easeOut
        }
    }

    // Above everything, dialogs and what dims the window behind them included (Qt lays those at
    // 1,000,001): the window can always be moved, resized and closed.
    TitleBar {
        id: titleBar

        objectName: "titleBar"
        z: 2000000
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.top: parent.top
        anchors.margins: window.frameWidth
        hostWindow: window
        own: window.ownBar
        implicitHeight: window.barHeight
        systemButtons: window.systemFrame !== 0
        before: window.systemButtons
        systemDoubleClick: () => window.memory?.titleDoubleClicked?.() ?? false
        band: Theme.windowBand
        workspace: window.workspace
        sidebarHidden: window.memory?.sidebarHidden ?? false
        onSidebarToggled: window.memory?.hideSidebar(!sidebarHidden)
    }

    ResizeBand {
        z: titleBar.z + 1
        anchors.fill: parent
        visible: window.floating
        hostWindow: window
    }

    Component {
        id: connecting

        ConnectingPage {
            focus: true
        }
    }

    Component {
        id: unavailable

        AccountsUnavailablePage {
            focus: true
            accounts: window.accounts
        }
    }

    Component {
        id: workspaceComponent

        Workspace {
            focus: true
            accounts: window.accounts
            keysHeld: activation.running
            memory: window.memory
            sidebarHidden: titleBar.sidebarHidden
            onSidebarMissed: reason => titleBar.land(reason)
            onLibrariesRequested: {
                window.memory?.hideSidebar(false)
                // Once it is there to take the keyboard.
                Qt.callLater(() => window.workspace?.showLibraries())
            }
        }
    }

    Component {
        id: stopped

        StoppedPage {
            focus: true
            detail: window.status?.problem ?? ""
            note: window.accounts?.stoppedNote ?? ""
            starting: window.status?.busy ?? false
            onStartRequested: window.status?.startAgain()
        }
    }

    Component {
        id: noBus

        NoBusPage {
            focus: true
            detail: window.status?.problem ?? ""
            retrying: window.status?.busy ?? false
            onRetryRequested: window.status?.startAgain()
        }
    }

    Component {
        id: notOurService

        NotOurServicePage {
            focus: true
            body: window.status?.body ?? ""
            detail: window.status?.problem ?? ""
            retrying: window.status?.busy ?? false
            onRetryRequested: window.status?.startAgain()
        }
    }

    Component {
        id: notAnswering

        NotAnsweringPage {
            focus: true
            detail: window.status?.problem ?? ""
            retrying: window.status?.busy ?? false
            onRetryRequested: window.status?.startAgain()
        }
    }
}
