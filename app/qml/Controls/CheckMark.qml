// The box of a check box (DESIGN §12.6): empty, with a check, or with a dash for "partly". It only
// shows; what it belongs to takes the clicks and says what it is.
import QtQuick
import io.github.dogusp.AsyaDrive

Rectangle {
    id: box

    property bool on: false
    // Some of what it stands for is chosen, and some is not; `on` does not count then.
    property bool partly: false
    // The pointer is on what it belongs to, or presses it.
    property bool hovered: false
    property bool down: false

    readonly property bool filled: on || partly

    implicitWidth: Theme.checkBox
    implicitHeight: Theme.checkBox
    radius: Theme.radiusCheck
    color: filled ? Theme.accent : Theme.field
    border.color: Theme.control
    border.width: filled ? 0 : Theme.checkBoxBorder

    Behavior on color {
        ColorAnimation { duration: Theme.fast }
    }

    Icon {
        objectName: "checkMark"
        anchors.centerIn: parent
        size: Theme.checkBox - Theme.space1
        name: box.partly ? "minus" : "check"
        color: Theme.textOnAccent
        visible: box.filled
    }

    Rectangle {
        anchors.fill: parent
        radius: parent.radius
        visible: box.enabled
        color: box.down ? Theme.pressedOverlay : (box.hovered ? Theme.hoverOverlay : Theme.none)
    }
}
