// A choice that is taken or not (DESIGN §12.6), with its words beside it: all of it is the target. It
// shows what the Rust side says and asks for the other with `turned`; it never moves by itself.
import QtQuick
import QtQuick.Layouts
import QtQuick.Templates as T
import io.github.dogusp.AsyaDrive

T.AbstractButton {
    id: control

    // The line under the words.
    property string description
    property bool on: false
    // Some of what it stands for is chosen, and some is not. A press asks for all of it.
    property bool partly: false

    // The user wants it on, or off.
    signal turned(bool on)

    implicitWidth: implicitContentWidth + leftPadding + rightPadding
    implicitHeight: Math.max(Theme.pointerTarget,
                             implicitContentHeight + topPadding + bottomPadding)
    topPadding: Theme.space1
    bottomPadding: Theme.space1
    hoverEnabled: true
    focusPolicy: Qt.StrongFocus
    opacity: enabled ? 1 : Theme.disabledOpacity
    onClicked: turned(partly || !on)
    // The template's own state is what a screen reader is told (`qml-controls`). It turns itself with
    // a press; what holds is what the Rust side says.
    checkable: true
    checked: on && !partly
    onToggled: checked = Qt.binding(() => control.on && !control.partly)

    contentItem: RowLayout {
        spacing: Theme.space3

        CheckMark {
            objectName: "box"
            Layout.alignment: Qt.AlignTop
            // Beside the first line of the words.
            Layout.topMargin: Math.max(0, (Theme.lineHeight(Theme.Body) - height) / 2)
            on: control.on
            partly: control.partly
            hovered: control.hovered
            down: control.down
        }

        ColumnLayout {
            Layout.fillWidth: true
            spacing: 0

            Label {
                Layout.fillWidth: true
                words: control.text
                wrapMode: Text.Wrap
                Accessible.ignored: true
            }

            Label {
                Layout.fillWidth: true
                visible: text !== ""
                words: control.description
                textStyle: Theme.Caption
                color: Theme.muted
                wrapMode: Text.Wrap
                Accessible.ignored: true
            }
        }
    }

    background: Item {
        FocusRing {
            objectName: "focusRing"
            target: control
        }
    }

    Accessible.role: Accessible.CheckBox
    Accessible.name: text
    Accessible.description: description
    Accessible.checkable: true
    Accessible.checked: on && !partly
    Accessible.checkStateMixed: partly
    Accessible.onToggleAction: if (enabled) control.turned(control.partly || !control.on)
}
