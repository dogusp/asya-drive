// A row of the page that adds a library (DESIGN §22.3): a site, one of its libraries, or the heading above some of
// them. The row is one stop for the arrow keys, with its button after it for Tab; Enter presses that button.
import QtQuick
import QtQuick.Layouts
import io.github.dogusp.AsyaDrive

FocusScope {
    id: row

    required property int index
    // `SiteEntry` in app/src/accounts/libraries.rs.
    required property var entry
    // The keyboard comes to this one.
    required property bool current
    // Without room beside the text the button stands under it.
    property bool compact: false
    // An older question's answer: nothing in it can be pressed.
    property bool dimmed: false
    readonly property bool heading: entry.kind === "heading"
    readonly property bool added: entry.added ?? false
    readonly property alias button: button

    // Its button, or Enter.
    signal pressed()
    // The focus came into it, or a click did.
    signal chosen()

    function take(reason) {
        face.byMouse = reason === Qt.MouseFocusReason
        face.forceActiveFocus(reason)
    }

    implicitHeight: heading ? title.implicitHeight + 2 * Theme.space2
        : Math.max(Theme.scaled(Theme.siteRow), grid.implicitHeight + 2 * Theme.space2)
    onActiveFocusChanged: if (activeFocus) chosen()

    // A heading is a band across the card.
    Rectangle {
        anchors.fill: parent
        visible: row.heading
        color: Theme.subtle
    }

    Label {
        id: title

        objectName: "siteHeading"
        x: Theme.space4
        width: parent.width - 2 * Theme.space4
        anchors.verticalCenter: parent.verticalCenter
        visible: row.heading
        text: row.entry.title ?? ""
        textStyle: Theme.Small
        strong: true
        wrapMode: Text.Wrap
        Accessible.role: Accessible.Heading
    }

    Rectangle {
        width: parent.width
        height: Theme.lineWidth
        visible: row.index > 0
        color: Theme.divider
    }

    Item {
        id: face

        property bool byMouse: false
        readonly property bool visualFocus: activeFocus && !byMouse

        objectName: "face"
        anchors.fill: parent
        visible: !row.heading
        focus: true
        // Qt lets no item give up its stop while it has the keyboard.
        activeFocusOnTab: row.current || activeFocus
        Keys.onReturnPressed: event => { if (!event.isAutoRepeat) row.press() }
        Keys.onEnterPressed: event => { if (!event.isAutoRepeat) row.press() }
        Keys.onSpacePressed: event => { if (!event.isAutoRepeat) row.press() }

        Accessible.role: Accessible.ListItem
        Accessible.name: row.entry.title ?? ""
        Accessible.description: row.entry.description ?? ""
        Accessible.focusable: true

        MouseArea {
            id: pointer

            anchors.fill: parent
            hoverEnabled: true
            // It only comes here: what adds a folder to the computer is the button.
            onClicked: row.take(Qt.MouseFocusReason)
        }

        FocusRing {
            objectName: "focusRing"
            target: face
            inside: true
        }

        ToolTip {
            text: row.entry.tip ?? ""
            visible: text !== "" && (pointer.containsMouse || face.visualFocus)
        }
    }

    function press() {
        if (button.wanted && button.visible && !button.busy)
            pressed()
    }

    Expandable {
        target: face
        expandable: row.entry.opens ?? false
        expanded: row.entry.opened ?? false
    }

    GridLayout {
        id: grid

        anchors.left: parent.left
        anchors.right: parent.right
        anchors.verticalCenter: parent.verticalCenter
        anchors.leftMargin: Theme.space4 + (row.entry.child ? Theme.chip + Theme.space3 : 0)
        anchors.rightMargin: Theme.space4
        visible: !row.heading
        opacity: row.dimmed ? Theme.disabledOpacity : 1
        columns: 3
        columnSpacing: Theme.space3
        rowSpacing: Theme.space1

        Rectangle {
            Layout.row: 0
            Layout.column: 0
            visible: !row.entry.child
            implicitWidth: Theme.chip
            implicitHeight: Theme.chip
            radius: Theme.radiusChip
            color: Theme.subtle

            Icon {
                anchors.centerIn: parent
                name: "layout-grid"
            }
        }

        ColumnLayout {
            Layout.row: 0
            Layout.column: 1
            Layout.fillWidth: true
            spacing: 0

            Label {
                objectName: "siteName"
                Layout.fillWidth: true
                text: row.entry.title ?? ""
                strong: true
                elide: Text.ElideRight
                Accessible.ignored: true
            }

            Label {
                objectName: "siteText"
                Layout.fillWidth: true
                visible: text !== ""
                text: row.entry.text ?? ""
                textStyle: Theme.Caption
                color: Theme.muted
                elide: Text.ElideRight
                Accessible.ignored: true
            }
        }

        Row {
            Layout.row: row.compact ? 1 : 0
            Layout.column: row.compact ? 1 : 2
            // Not by the button's `visible`: that is false in a hidden parent, and neither would show again.
            visible: row.added || (button.wanted && !row.dimmed)
            spacing: Theme.space2

            Icon {
                anchors.verticalCenter: parent.verticalCenter
                visible: row.added
                name: "check"
                color: Theme.success
            }

            Label {
                objectName: "added"
                anchors.verticalCenter: parent.verticalCenter
                visible: row.added
                text: "Added"
                textStyle: Theme.Small
                strong: true
                Accessible.ignored: true
            }

            ActionButton {
                id: button

                objectName: (row.entry.opens ? "siteChoose" : "siteAdd") + row.index
                width: implicitWidth
                visible: wanted && !row.dimmed
                focusPolicy: row.current || activeFocus ? Qt.StrongFocus : Qt.ClickFocus
                spec: row.entry.button ?? null
                Accessible.name: row.entry.buttonSpoken || text
                onRequested: row.pressed()
            }
        }
    }
}
