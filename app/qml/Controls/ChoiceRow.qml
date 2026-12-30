// One of a few ways, of which exactly one holds (DESIGN §12.21, §20.10): a round mark, what it is called and
// what it means. The whole row is the target. It shows what the Rust side says and asks for itself with
// `chosen`; it never moves by itself.
//
// One that can't be had says why in the place of its meaning, and stays in reach of the keyboard, so that the
// reason is heard.
import QtQuick
import QtQuick.Layouts
import QtQuick.Templates as T
import io.github.dogusp.AsyaDrive

T.AbstractButton {
    id: control

    // What it means, or why it can't be had.
    property string description
    // The name of that line, for the tests.
    property string descriptionName: "choiceText"
    property bool on: false
    // It can be had.
    property bool possible: true

    // Tab comes to it: the one that holds is its group's one stop.
    property bool stops: on

    // The user wants this one.
    signal chosen()

    function choose() {
        if (enabled && possible && !on)
            chosen()
    }

    implicitWidth: implicitContentWidth + leftPadding + rightPadding
    implicitHeight: Math.max(Theme.pointerTarget,
                             implicitContentHeight + topPadding + bottomPadding)
    padding: Theme.space3
    hoverEnabled: true
    focusPolicy: stops ? Qt.StrongFocus : Qt.ClickFocus
    opacity: enabled ? 1 : Theme.disabledOpacity
    onClicked: choose()
    // The template's own state is what a screen reader is told (`qml-controls`). It turns itself with
    // a press; what holds is what the Rust side says.
    checkable: true
    checked: on
    onToggled: checked = Qt.binding(() => control.on)

    contentItem: RowLayout {
        spacing: Theme.space3

        Rectangle {
            objectName: "mark"
            Layout.alignment: Qt.AlignTop
            // Beside the first line of the words.
            Layout.topMargin: Math.max(0, (Theme.lineHeight(Theme.Body) - height) / 2)
            implicitWidth: Theme.checkBox
            implicitHeight: Theme.checkBox
            radius: width / 2
            color: Theme.field
            border.color: control.on ? Theme.accent : Theme.control
            border.width: Theme.checkBoxBorder
            opacity: control.possible ? 1 : Theme.disabledOpacity

            Rectangle {
                objectName: "dot"
                anchors.centerIn: parent
                width: Theme.checkBox / 2
                height: width
                radius: width / 2
                color: Theme.accent
                visible: control.on
            }
        }

        ColumnLayout {
            Layout.fillWidth: true
            spacing: 0

            Label {
                Layout.fillWidth: true
                words: control.text
                strong: true
                wrapMode: Text.Wrap
                opacity: control.possible ? 1 : Theme.disabledOpacity
                Accessible.ignored: true
            }

            RowLayout {
                Layout.fillWidth: true
                visible: control.description !== ""
                spacing: Theme.space2

                Icon {
                    Layout.alignment: Qt.AlignTop
                    visible: !control.possible
                    name: "info"
                    color: Theme.text
                }

                Label {
                    objectName: control.descriptionName
                    Layout.fillWidth: true
                    words: control.description
                    textStyle: Theme.Caption
                    color: control.possible ? Theme.muted : Theme.text
                    wrapMode: Text.Wrap
                    Accessible.ignored: true
                }
            }
        }
    }

    background: Rectangle {
        radius: Theme.radiusCard
        color: Theme.surface
        border.color: control.on ? Theme.accent : Theme.line
        border.width: Theme.lineWidth

        Rectangle {
            anchors.fill: parent
            radius: parent.radius
            visible: control.enabled && control.possible
            color: control.down ? Theme.pressedOverlay
                : (control.hovered ? Theme.hoverOverlay : Theme.none)
        }

        FocusRing {
            objectName: "focusRing"
            target: control
            targetRadius: Theme.radiusCard
        }
    }

    Accessible.role: Accessible.RadioButton
    Accessible.name: text
    Accessible.description: (possible ? "" : "Not available. ") + description
    Accessible.checkable: true
    Accessible.checked: on
    Accessible.onToggleAction: control.choose()
    Accessible.onPressAction: control.choose()
}
