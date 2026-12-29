// One of a few choices (DESIGN §12.8). Up and Down change it without opening; Space and Alt+Down
// open the list. It shows `current`, which the Rust side keeps, and asks for another with `chosen`.
import QtQuick
import QtQuick.Templates as T
import io.github.dogusp.AsyaDrive

T.ComboBox {
    id: control

    // What it is called; the row beside it draws the words.
    required property string name
    property string description
    // The chosen row; -1 when it is none of them, which `placeholder` then says.
    property int current: -1
    property string placeholder

    // The user chose the row `index`.
    signal chosen(int index)

    // The template sets its own index when the user chooses, which would end a binding.
    onCurrentChanged: currentIndex = current
    // After its model, which starts at the first row.
    Component.onCompleted: currentIndex = current
    // Also for the row it shows already: `current` may still be on its way to another one.
    onActivated: index => chosen(index)

    FontMetrics {
        id: metrics

        font: Theme.font(Theme.Body, false, false)
    }

    // The width of the longest choice, so that the box does not move with it. `height` is read so
    // that it follows the text size, which a call alone does not.
    readonly property real longest: metrics.height > 0
        ? Math.ceil(Math.max(...control.model.map(text => metrics.advanceWidth(text)),
                             metrics.advanceWidth(control.placeholder)))
        : 0

    displayText: currentIndex < 0 ? placeholder : currentText
    implicitWidth: longest + leftPadding + rightPadding
    implicitHeight: Math.max(Theme.controlHeight,
                             implicitContentHeight + topPadding + bottomPadding)
    leftPadding: Theme.space3
    rightPadding: Theme.space3 + Theme.iconSmall + Theme.space2
    topPadding: Theme.space2
    bottomPadding: Theme.space2
    hoverEnabled: true
    focusPolicy: Qt.StrongFocus
    opacity: enabled ? 1 : Theme.disabledOpacity

    // Esc closes the list, not the page behind it.
    Keys.onShortcutOverride: event => {
        event.accepted = event.key === Qt.Key_Escape && control.popup.visible
    }
    Keys.onPressed: event => {
        const opens = event.key === Qt.Key_Down && (event.modifiers & Qt.AltModifier)
        event.accepted = opens
        if (opens)
            control.popup.open()
    }

    contentItem: Label {
        text: control.displayText
        color: control.currentIndex < 0 ? Theme.muted : Theme.text
        verticalAlignment: Text.AlignVCenter
        elide: Text.ElideRight
        Accessible.ignored: true
    }

    indicator: Icon {
        x: control.width - width - Theme.space3
        y: (control.height - height) / 2
        name: "chevron-right"
        rotation: Theme.chevronOpen
        color: Theme.muted
    }

    background: Rectangle {
        radius: Theme.radiusControl
        color: Theme.field
        border.color: Theme.control
        border.width: Theme.lineWidth

        Rectangle {
            anchors.fill: parent
            radius: parent.radius
            visible: control.enabled
            color: control.down ? Theme.pressedOverlay
                : (control.hovered ? Theme.hoverOverlay : Theme.none)
        }

        FocusRing {
            objectName: "focusRing"
            target: control
        }
    }

    delegate: T.ItemDelegate {
        id: row

        required property int index
        required property string modelData
        readonly property bool isChosen: index === control.currentIndex

        objectName: "choice" + index
        width: ListView.view?.width ?? 0
        height: Math.max(Theme.scaled(Theme.treeRowHeight), implicitContentHeight)
        leftPadding: Theme.space3
        rightPadding: Theme.space3
        hoverEnabled: true
        highlighted: control.highlightedIndex === index

        contentItem: Item {
            implicitHeight: words.implicitHeight

            Label {
                id: words

                anchors.left: parent.left
                anchors.right: mark.left
                anchors.rightMargin: Theme.space2
                anchors.verticalCenter: parent.verticalCenter
                text: row.modelData
                elide: Text.ElideRight
                Accessible.ignored: true
            }

            Icon {
                id: mark

                anchors.right: parent.right
                anchors.verticalCenter: parent.verticalCenter
                name: "check"
                color: Theme.accent
                visible: row.isChosen
            }
        }

        background: Rectangle {
            radius: Theme.radiusChip
            color: row.isChosen ? Theme.selected : Theme.none

            Rectangle {
                anchors.fill: parent
                radius: parent.radius
                visible: row.highlighted
                color: Theme.hoverOverlay
            }
        }

        Accessible.role: Accessible.ListItem
        Accessible.name: modelData
        Accessible.selectable: true
        Accessible.selected: isChosen
    }

    popup: T.Popup {
        y: control.height + Theme.space1
        width: control.width + 2 * Theme.space2
        height: implicitContentHeight + topPadding + bottomPadding
        margins: Theme.space2
        padding: Theme.space1

        contentItem: ListView {
            implicitHeight: contentHeight
            clip: true
            model: control.popup.visible ? control.delegateModel : null
            currentIndex: control.highlightedIndex
            boundsBehavior: Flickable.StopAtBounds
            Accessible.role: Accessible.List
            Accessible.name: control.name
        }

        background: Rectangle {
            radius: Theme.radiusControl
            color: Theme.surface
            border.color: Theme.line
            border.width: Theme.lineWidth

            Shadow {
                targetRadius: Theme.radiusControl
            }
        }
    }

    Accessible.role: Accessible.ComboBox
    Accessible.name: name + ", " + displayText
    Accessible.description: description
}
