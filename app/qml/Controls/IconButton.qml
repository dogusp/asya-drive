// A button that is only an icon (DESIGN §12.4): a `pointerTarget` square with a tooltip, whose
// text is also its accessible name.
import QtQuick
import QtQuick.Templates as T
import io.github.dogusp.AsyaDrive

T.AbstractButton {
    id: control

    required property string iconName
    // The keys that do the same, for the tooltip and screen readers; empty for none.
    property string shortcut
    // It looks pressed: what it opened is open.
    property bool lit: false

    implicitWidth: Theme.pointerTarget
    implicitHeight: Theme.pointerTarget
    hoverEnabled: true
    focusPolicy: Qt.StrongFocus
    opacity: enabled ? 1 : Theme.disabledOpacity

    Keys.onReturnPressed: event => { if (!event.isAutoRepeat) clicked() }
    Keys.onEnterPressed: event => { if (!event.isAutoRepeat) clicked() }

    contentItem: Item {
        Icon {
            anchors.centerIn: parent
            name: control.iconName
        }
    }

    background: Rectangle {
        radius: Theme.radiusControl
        color: control.down || control.lit ? Theme.pressedOverlay
            : (control.hovered ? Theme.hoverOverlay : Theme.none)

        FocusRing {
            objectName: "focusRing"
            target: control
        }
    }

    ToolTip {
        text: control.shortcut !== "" ? control.text + " (" + Theme.keys(control.shortcut) + ")" : control.text
        // What the button opened lies where the tip would be.
        visible: (control.hovered || control.visualFocus) && !control.lit
    }

    Accessible.role: Accessible.Button
    Accessible.name: text
    Accessible.description: Theme.keys(shortcut)
}
