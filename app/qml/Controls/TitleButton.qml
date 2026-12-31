// A round window button (DESIGN §4.6): a circle with its sign in the middle. What can be pressed is
// more than the circle: `before`, `after`, `above` and `below` are the room round it that counts too.
// A click leaves the keyboard focus where it was; Tab reaches the button.
import QtQuick
import QtQuick.Templates as T
import io.github.dogusp.AsyaDrive

T.AbstractButton {
    id: control

    required property string iconName
    property int before: 0
    property int after: 0
    property int above: 0
    property int below: 0
    // Windows 11 has the pointer over the button, or holds it down, and Qt hears nothing of either:
    // `cpp/window_frame_windows.cpp` alone writes them.
    property bool systemOver: false
    property bool systemDown: false

    implicitWidth: before + Theme.titleCircle + after
    implicitHeight: above + Theme.titleCircle + below
    leftInset: before
    rightInset: after
    topInset: above
    bottomInset: below
    leftPadding: before
    rightPadding: after
    topPadding: above
    bottomPadding: below
    focusPolicy: Qt.TabFocus
    hoverEnabled: true

    Keys.onReturnPressed: event => { if (!event.isAutoRepeat) clicked() }
    Keys.onEnterPressed: event => { if (!event.isAutoRepeat) clicked() }

    contentItem: Item {
        Icon {
            anchors.centerIn: parent
            name: control.iconName
            size: Theme.titleSign
            stroke: Theme.titleSignStroke
            // Another window is in front: the signs step back.
            color: control.Window.active ? Theme.text : Theme.muted
        }
    }

    background: Rectangle {
        id: circle

        objectName: "circle"
        radius: height / 2
        color: control.down || control.systemDown ? Theme.titleButtonPressed
            : (control.hovered || control.systemOver ? Theme.titleButtonHover : Theme.titleButton)
        border.width: Theme.highContrast ? Theme.lineWidth : 0
        border.color: Theme.control

        Behavior on color {
            ColorAnimation { duration: Theme.fast }
        }

        // Inside, so that the rings of neighbours never meet.
        FocusRing {
            objectName: "focusRing"
            target: control
            targetRadius: circle.radius
            inside: true
        }

        // Under the circle, not under all that can be pressed.
        ToolTip {
            text: control.text
            visible: control.hovered || control.visualFocus
        }
    }

    Accessible.role: Accessible.Button
    Accessible.name: text
}
