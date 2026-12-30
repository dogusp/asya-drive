// What is always kept on this computer (DESIGN §20.5): a row for each, with the button that ends it. The list is
// one stop for Tab; Up, Down, Home and End go from row to row.
import QtQuick
import QtQuick.Layouts
import io.github.dogusp.AsyaDrive

ColumnLayout {
    id: list

    // `KeptRow`s of app/src/accounts/view.rs.
    required property var kept
    // The row Tab comes to.
    property int current: 0
    readonly property int count: rows.count

    signal stopRequested(string key)
    // The row with the keyboard left, and none is after it.
    signal emptied(int reason)

    objectName: "keptList"
    spacing: 0
    Accessible.role: Accessible.List
    Accessible.name: "Always keep on this device"

    onKeptChanged: follow()
    Component.onCompleted: follow()

    // Takes in what differs: a row that stays keeps its button, and with it the keyboard.
    function follow() {
        const wanted = new Set(kept.map(row => row.key))
        const before = current < rows.count ? rows.get(current).key : ""
        let left = -1
        let reason = Qt.OtherFocusReason
        for (let at = rows.count - 1; at >= 0; --at) {
            if (wanted.has(rows.get(at).key))
                continue
            const button = view.itemAt(at)?.button
            if (button?.activeFocus) {
                left = at
                reason = button.focusReason
            } else if (left > at) {
                left -= 1
            }
            rows.remove(at)
        }
        for (let at = 0; at < kept.length; ++at) {
            let old = at
            while (old < rows.count && rows.get(old).key !== kept[at].key)
                ++old
            if (old >= rows.count) {
                rows.insert(at, kept[at])
                if (left >= at)
                    left += 1
            } else {
                if (old !== at)
                    rows.move(old, at, 1)
                rows.set(at, kept[at])
            }
        }
        // The row Tab comes to stays the same one, wherever it is now.
        const same = kept.findIndex(row => row.key === before)
        current = Math.max(0, Math.min(left >= 0 ? left : same >= 0 ? same : current, rows.count - 1))
        if (left < 0)
            return
        if (left < rows.count)
            view.itemAt(left)?.button.forceActiveFocus(reason)
        else
            emptied(reason)
    }

    function go(row) {
        const to = Math.max(0, Math.min(rows.count - 1, row))
        current = to
        view.itemAt(to)?.button.forceActiveFocus(Qt.TabFocusReason)
    }

    ListModel {
        id: rows
    }

    Repeater {
        id: view

        model: rows

        ColumnLayout {
            id: entry

            required property int index
            required property string key
            required property string icon
            required property string name
            required property string place
            required property string figure
            required property string spoken
            required property string stop
            readonly property alias button: button
            readonly property bool narrow: list.width < Theme.scaled(Theme.flowWidth)

            objectName: "kept" + index
            Layout.fillWidth: true
            spacing: 0
            Accessible.role: Accessible.ListItem
            Accessible.name: spoken

            Rectangle {
                Layout.fillWidth: true
                implicitHeight: Theme.lineWidth
                visible: entry.index > 0
                color: Theme.divider
            }

            RowLayout {
                Layout.fillWidth: true
                Layout.minimumHeight: Theme.scaled(Theme.rowHeight)
                spacing: Theme.space3

                Icon {
                    name: entry.icon
                    color: Theme.muted
                }

                ColumnLayout {
                    Layout.fillWidth: true
                    spacing: 0

                    Label {
                        id: nameLabel

                        objectName: "keptName"
                        Layout.fillWidth: true
                        text: entry.name
                        elide: Text.ElideMiddle
                        Accessible.ignored: true

                        HoverHandler {
                            id: nameHover
                        }

                        ToolTip {
                            text: entry.name
                            visible: nameLabel.truncated && nameHover.hovered
                        }
                    }

                    Label {
                        Layout.fillWidth: true
                        text: entry.place
                        textStyle: Theme.Caption
                        color: Theme.muted
                        elide: Text.ElideMiddle
                        Accessible.ignored: true
                    }

                    Label {
                        Layout.fillWidth: true
                        visible: entry.narrow && text !== ""
                        text: entry.figure
                        textStyle: Theme.Caption
                        tabular: true
                        color: Theme.muted
                        wrapMode: Text.Wrap
                        Accessible.ignored: true
                    }
                }

                Label {
                    objectName: "keptFigure"
                    visible: !entry.narrow && text !== ""
                    text: entry.figure
                    textStyle: Theme.Small
                    tabular: true
                    color: Theme.muted
                    Accessible.ignored: true
                }

                IconButton {
                    id: button

                    objectName: "stopKeeping"
                    iconName: "x"
                    text: entry.stop
                    focusPolicy: list.current === entry.index ? Qt.StrongFocus : Qt.ClickFocus
                    Accessible.description: entry.spoken
                    onActiveFocusChanged: if (activeFocus) list.current = entry.index
                    onClicked: list.stopRequested(entry.key)
                    Keys.onUpPressed: list.go(entry.index - 1)
                    Keys.onDownPressed: list.go(entry.index + 1)
                    Keys.onPressed: event => {
                        if (event.key === Qt.Key_Home)
                            list.go(0)
                        else if (event.key === Qt.Key_End)
                            list.go(list.count - 1)
                        else
                            return
                        event.accepted = true
                    }
                }
            }
        }
    }
}
