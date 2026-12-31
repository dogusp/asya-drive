// A row of the folder tree (DESIGN §8.1, §19.5): a folder with its box and its size, a folder that
// can't be chosen with the reason, the files outside folders, or the place where a folder is being
// read or could not be. `ListRow` in app/src/accounts/view.rs says which.
//
// The current row is the tree's one stop for Tab; the page takes its keys.
import QtQuick
import QtQuick.Layouts
import QtQuick.Templates as T
import io.github.dogusp.AsyaDrive

T.Control {
    id: row

    required property int index
    required property var entry
    // The keyboard comes to this row.
    property bool current: false

    readonly property string kind: entry.kind
    readonly property bool folder: kind === "folder"
    readonly property bool boxed: entry.mark !== ""
    readonly property bool partly: entry.mark === "partly"
    readonly property bool on: entry.mark === "checked"
    // The box can be turned.
    readonly property bool turns: folder && boxed

    // It is to open or close.
    signal opened()
    // Its box was clicked.
    signal turned()
    // **Try again**.
    signal pressed()
    // The focus came into the row, or a click did.
    signal chosen()
    // The keyboard came into the row, which may be scrolled away.
    signal reached()

    // What Enter and a screen reader's press do.
    function press() {
        if (entry.button.text !== "" && !entry.button.busy)
            pressed()
        else if (entry.opens)
            opened()
    }

    function take(reason) {
        forceActiveFocus(reason)
    }

    implicitHeight: Math.max(Theme.scaled(Theme.treeRowHeight), implicitContentHeight)
    // Without room for both, the caption stands under the name.
    readonly property bool compact: width < Theme.scaled(Theme.flowWidth)
    // What a row at the deepest level needs besides its indent.
    readonly property real needed: Theme.space2 + rightPadding + Theme.disclosureTarget
        + Theme.checkBox + Theme.iconSmall + 2 * Theme.space2 + Theme.space3
        + Theme.scaled(Theme.columnSize) + Theme.treeNameLeast
    readonly property real indent: Math.max(Theme.space1, Math.min(
        Theme.treeIndent, (width - needed) / Theme.treeDeepest))

    leftPadding: Theme.space2 + Math.min(entry.level, Theme.treeDeepest) * indent
    rightPadding: Theme.space4
    // Qt lets no item give up its stop while it has the keyboard.
    focusPolicy: current || activeFocus ? Qt.StrongFocus : Qt.ClickFocus
    hoverEnabled: true
    onActiveFocusChanged: {
        if (!activeFocus)
            return
        chosen()
        // A row that moved under a click would lose it.
        if (focusReason !== Qt.MouseFocusReason)
            reached()
    }

    background: Rectangle {
        color: row.current ? Theme.selected : Theme.none

        Rectangle {
            anchors.fill: parent
            color: row.hovered ? Theme.hoverOverlay : Theme.none
        }

        FocusRing {
            objectName: "rowRing"
            target: row
            inside: true
        }

        MouseArea {
            anchors.fill: parent
            onPressed: row.take(Qt.MouseFocusReason)
            onDoubleClicked: if (row.entry.opens) row.opened()
        }
    }

    Expandable {
        target: row
        expandable: row.entry.opens
        expanded: row.entry.opened
    }

    contentItem: RowLayout {
        spacing: 0

        Item {
            implicitWidth: Theme.disclosureTarget
            implicitHeight: Theme.disclosureTarget

            Icon {
                objectName: "chevron"
                anchors.centerIn: parent
                size: Theme.iconSmall
                name: "chevron-right"
                color: Theme.muted
                visible: row.entry.opens
                rotation: row.entry.opened ? Theme.chevronOpen : 0

                Behavior on rotation {
                    enabled: !Theme.reducedMotion
                    NumberAnimation { duration: Theme.base; easing.type: Theme.easeOut }
                }
            }

            MouseArea {
                objectName: "disclosure"
                anchors.fill: parent
                enabled: row.entry.opens
                onPressed: row.take(Qt.MouseFocusReason)
                onClicked: row.opened()
                // Two clicks close together open and close.
                onDoubleClicked: row.opened()
            }
        }

        Item {
            Layout.fillHeight: true
            Layout.rightMargin: Theme.space2
            implicitWidth: Theme.checkBox
            implicitHeight: Theme.checkBox
            visible: row.boxed || row.kind === "wait"

            CheckMark {
                objectName: "box"
                anchors.centerIn: parent
                visible: row.boxed && !row.entry.busy
                enabled: row.turns
                opacity: enabled ? 1 : Theme.disabledOpacity
                on: row.on
                partly: row.partly
                hovered: boxArea.containsMouse
                down: boxArea.pressed
            }

            // It turns once the folders beside it are there.
            Spinner {
                objectName: "rowSpinner"
                anchors.centerIn: parent
                size: Theme.spinnerSmall
                color: Theme.muted
                visible: row.entry.busy || row.kind === "wait"
            }

            MouseArea {
                id: boxArea

                objectName: "boxArea"
                anchors.fill: parent
                // The target reaches into the space around the box.
                anchors.leftMargin: -Theme.space1
                anchors.rightMargin: -Theme.space1
                enabled: row.turns
                hoverEnabled: true
                onPressed: row.take(Qt.MouseFocusReason)
                onClicked: row.turned()
                onDoubleClicked: row.turned()
            }
        }

        Icon {
            Layout.rightMargin: Theme.space2
            visible: name !== ""
            size: Theme.iconSmall
            name: row.entry.icon
            color: Theme.muted
        }

        GridLayout {
            Layout.fillWidth: true
            columns: row.compact ? 1 : 2
            columnSpacing: Theme.space3
            rowSpacing: 0

            Label {
                id: title

                objectName: "rowTitle"
                Layout.fillWidth: true
                // Only what stands beside it ends its column: alone, it takes the whole width.
                Layout.maximumWidth: row.compact ? Number.POSITIVE_INFINITY
                                                 : Math.ceil(implicitWidth)
                // A long reason leaves the name its part.
                Layout.minimumWidth: row.compact ? 0 : Math.min(Math.ceil(implicitWidth),
                                                                row.width / 3)
                text: row.entry.title
                color: row.boxed ? Theme.text : Theme.muted
                elide: Text.ElideMiddle
                Accessible.ignored: true
            }

            Label {
                id: caption

                objectName: "rowText"
                Layout.fillWidth: true
                visible: text !== "" || !row.compact
                words: row.entry.text
                textStyle: Theme.Caption
                color: Theme.muted
                elide: Text.ElideRight
                Accessible.ignored: true
            }
        }

        LinkButton {
            objectName: "rowButton"
            Layout.leftMargin: Theme.space3
            visible: text !== "" && !row.entry.button.busy
            text: row.entry.button.text
            // Enter on the row does it.
            focusPolicy: Qt.NoFocus
            Accessible.ignored: true
            onClicked: row.pressed()
        }

        // The library of this shortcut is being added; its caption says so.
        Spinner {
            objectName: "rowAdding"
            Layout.leftMargin: Theme.space3
            size: Theme.spinnerSmall
            color: Theme.muted
            visible: row.entry.button.busy
        }

        Label {
            objectName: "rowSize"
            Layout.leftMargin: Theme.space3
            Layout.preferredWidth: Theme.scaled(Theme.columnSize)
            visible: row.entry.button.text === ""
            text: row.entry.figure
            textStyle: Theme.Caption
            tabular: true
            color: Theme.muted
            horizontalAlignment: Text.AlignRight
            Accessible.ignored: true
        }
    }

    // What is cut short, and why the first row can't be turned.
    ToolTip {
        text: [title.truncated && row.entry.reason === "" ? row.entry.title : "",
               caption.truncated ? row.entry.text : "",
               row.entry.reason].filter(part => part).join("\n")
        visible: text !== "" && (row.hovered || row.visualFocus)
    }

    Accessible.role: Accessible.TreeItem
    Accessible.name: entry.title
    Accessible.description: entry.spoken
    Accessible.focusable: true
    Accessible.checkable: boxed
    Accessible.checked: on
    Accessible.checkStateMixed: partly
    Accessible.onPressAction: press()
    Accessible.onToggleAction: if (turns) turned()
}
