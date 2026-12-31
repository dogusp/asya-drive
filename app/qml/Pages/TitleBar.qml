// The top of the window (DESIGN §4.6): the sidebar's button, "Asya Drive", the main menu's button and
// the window buttons. Its empty space drags the window; a double click maximises or restores it. With
// the desktop's own title bar over it, only the two buttons stay. On a Mac the system's window buttons stand
// at its left in place of ours.
//
// It draws no ground of its own: it lies above dialogs, so that the window can be moved, minimised and
// closed while one is open.
import QtQuick
import io.github.dogusp.AsyaDrive

Item {
    id: bar

    required property var hostWindow
    // The window draws its own title bar.
    required property bool own
    // The system has its own window buttons over the bar's left end (a Mac), as far in as `before`.
    property bool systemButtons: false
    property int before: 0
    // Does what the system has for a double click on a title bar; false where it has nothing.
    property var systemDoubleClick: () => false
    // How far the band for resizing reaches in here.
    required property int band
    // The page with the accounts, or null while another page shows.
    required property Item workspace
    readonly property QtObject accounts: workspace?.accounts ?? null
    readonly property bool hasSidebar: accounts?.sidebar ?? false
    required property bool sidebarHidden

    signal sidebarToggled()

    // Neither of its two buttons does anything while a dialog waits for its answer.
    readonly property bool free: workspace !== null && !workspace.dialogOpen

    readonly property alias menu: menu
    // The clicks on the empty space.
    readonly property alias taps: taps

    // Where the focus goes that the hidden sidebar would have.
    function land(reason) {
        toggle.forceActiveFocus(reason)
    }

    function toggleMenu(byKeyboard) {
        if (menu.opened)
            menu.close()
        else
            menu.openFrom(byKeyboard)
    }

    implicitHeight: Theme.titleArea
    Accessible.role: Accessible.ToolBar
    Accessible.name: "Title bar"

    Item {
        objectName: "dragArea"
        anchors.fill: parent

        DragHandler {
            target: null
            onActiveChanged: if (active) bar.hostWindow.startSystemMove()
        }

        TapHandler {
            id: taps

            enabled: bar.own
            gesturePolicy: TapHandler.DragThreshold
            onDoubleTapped: {
                if (!bar.systemDoubleClick())
                    buttons.toggleMaximised()
            }
        }
    }

    IconButton {
        id: toggle

        objectName: "sidebarToggle"
        anchors.left: parent.left
        anchors.leftMargin: bar.before + Theme.space2
        anchors.verticalCenter: parent.verticalCenter
        visible: bar.hasSidebar
        enabled: bar.free
        iconName: "panel-left"
        text: bar.sidebarHidden ? "Show the sidebar" : "Hide the sidebar"
        shortcut: "F9"
        onClicked: bar.sidebarToggled()
    }

    Label {
        objectName: "windowTitle"
        anchors.left: toggle.visible ? toggle.right : parent.left
        anchors.leftMargin: toggle.visible ? Theme.space2
            : (bar.before > 0 ? bar.before + Theme.space2 : Theme.space4)
        anchors.verticalCenter: parent.verticalCenter
        visible: bar.own
        text: bar.hostWindow.title
        textStyle: Theme.Small
        color: Theme.muted
        Accessible.role: Accessible.TitleBar
    }

    IconButton {
        id: menuButton

        objectName: "menuButton"
        anchors.right: buttons.visible ? buttons.left : parent.right
        anchors.rightMargin: buttons.visible ? Theme.titleCircleInset / 2 : Theme.space2
        anchors.verticalCenter: parent.verticalCenter
        visible: bar.workspace !== null
        enabled: bar.free
        lit: menu.opened
        iconName: "menu"
        text: "Main menu"
        shortcut: "F10"
        onClicked: bar.toggleMenu(visualFocus)
        Accessible.role: Accessible.ButtonMenu

        MainMenu {
            id: menu

            accounts: bar.accounts
            // Their right edges in line.
            x: menuButton.width - width
            y: menuButton.height + Theme.space1
        }
    }

    WindowButtons {
        id: buttons

        anchors.right: parent.right
        anchors.rightMargin: bar.band
        anchors.bottom: parent.bottom
        visible: bar.own && !bar.systemButtons
        hostWindow: bar.hostWindow
        band: bar.band
    }

    Shortcut {
        sequence: "F9"
        enabled: bar.free && bar.hasSidebar
        onActivated: bar.sidebarToggled()
    }
    Shortcut {
        sequence: "F10"
        enabled: bar.free
        onActivated: bar.toggleMenu(true)
    }
}
