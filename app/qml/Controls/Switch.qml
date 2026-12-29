// A setting that is on or off (DESIGN §12.5). It shows what the Rust side says and asks for the
// other one with `turned`; it never moves by itself. What nobody can say is drawn as neither: the
// thumb stands in the middle, in an outline.
import QtQuick
import QtQuick.Templates as T
import io.github.dogusp.AsyaDrive

T.AbstractButton {
    id: control

    // What it is called; the row beside it draws the words.
    required property string name
    property string description
    property bool on: false
    // Whether anyone can say that it is on or off.
    property bool known: true
    // A change is under way: a spinner shows, and it takes no other.
    property bool busy: false

    // The user wants it on, or off.
    signal turned(bool on)

    // What a press and a click on the row's words do.
    function flip() {
        if (enabled && !busy)
            turned(!known || !on)
    }

    implicitWidth: implicitContentWidth
    implicitHeight: Math.max(Theme.pointerTarget, implicitContentHeight)
    hoverEnabled: true
    focusPolicy: Qt.StrongFocus
    opacity: enabled ? 1 : Theme.disabledOpacity
    onClicked: flip()
    // A screen reader is told the template's own state (`qml-controls`), so it says the same. The
    // template turns itself with a press; what holds is what the Rust side says.
    checkable: true
    checked: known && on
    onToggled: checked = Qt.binding(() => control.known && control.on)

    contentItem: Item {
        implicitWidth: track.width + (control.busy ? spinner.implicitWidth + Theme.space2 : 0)
        implicitHeight: track.height

        Spinner {
            id: spinner

            objectName: "switchSpinner"
            anchors.right: track.left
            anchors.rightMargin: Theme.space2
            anchors.verticalCenter: track.verticalCenter
            size: Theme.spinnerSmall
            visible: control.busy
        }

        Rectangle {
            id: track

            objectName: "track"
            anchors.right: parent.right
            anchors.verticalCenter: parent.verticalCenter
            width: Theme.switchTrackWidth
            height: Theme.switchTrackHeight
            radius: Theme.radiusSwitch
            color: !control.known ? Theme.none : (control.on ? Theme.accent : Theme.control)
            border.color: Theme.control
            border.width: control.known ? 0 : Theme.focusRingWidth

            Behavior on color {
                ColorAnimation { duration: Theme.fast }
            }

            Rectangle {
                objectName: "thumb"
                anchors.verticalCenter: parent.verticalCenter
                x: {
                    const end = track.width - width - Theme.switchInset
                    if (!control.known)
                        return (track.width - width) / 2
                    return control.on ? end : Theme.switchInset
                }
                width: Theme.switchThumb
                height: width
                radius: width / 2
                color: !control.known ? Theme.control
                    : (control.on ? Theme.textOnAccent : Theme.surface)

                Behavior on x {
                    NumberAnimation {
                        duration: Theme.base
                        easing.type: Theme.easeOut
                    }
                }
            }

            Rectangle {
                anchors.fill: parent
                radius: parent.radius
                visible: control.enabled && !control.busy
                color: control.down ? Theme.pressedOverlay
                    : (control.hovered ? Theme.hoverOverlay : Theme.none)
            }

            FocusRing {
                objectName: "focusRing"
                target: control
                targetRadius: Theme.radiusSwitch
            }
        }
    }

    // The oldest Qt this builds with has no role for a switch (DESIGN §9.6).
    Accessible.role: Accessible.CheckBox
    Accessible.name: name
    Accessible.description: busy ? "Working. " + description : description
    Accessible.checkable: true
    Accessible.checked: known && on
    Accessible.checkStateMixed: !known
    Accessible.onToggleAction: control.flip()
}
