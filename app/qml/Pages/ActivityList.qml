// What was done lately (DESIGN §5.1): the newest entries, each a row that shows its file in the file
// manager where there is a file to show, or the files that stayed when a folder was removed.
import QtQuick
import QtQuick.Layouts
import QtQuick.Templates as T
import io.github.dogusp.AsyaDrive

ColumnLayout {
    id: list

    // `ActivityView` in app/src/accounts/view.rs.
    required property var activity
    // The rows there can be. They stay while the entries in them change, so the keyboard focus does.
    readonly property int most: 6
    // Without room for columns, what was done and when stand under the name.
    readonly property bool compact: width < Theme.scaled(Theme.flowWidth)

    signal chosen(string entry)
    // **Show all**.
    signal allRequested()

    spacing: 0
    Accessible.role: Accessible.List
    Accessible.name: "Recent activity"

    RowLayout {
        Layout.fillWidth: true
        Layout.bottomMargin: Theme.space1
        spacing: Theme.space3

        Label {
            Layout.fillWidth: true
            text: "Recent activity"
            textStyle: Theme.Heading
            wrapMode: Text.Wrap
            Accessible.role: Accessible.Heading
        }

        LinkButton {
            objectName: "showAll"
            visible: list.activity.rows.length > 0
            text: "Show all"
            Accessible.name: "Show all activity"
            onClicked: list.allRequested()
        }
    }

    Label {
        objectName: "noActivity"
        Layout.fillWidth: true
        visible: list.activity.rows.length === 0
        text: "Nothing yet. Changes appear here as they sync."
        color: Theme.muted
        wrapMode: Text.Wrap
    }

    Repeater {
        model: list.most

        T.AbstractButton {
            id: row

            required property int index
            readonly property var entry: list.activity.rows[index] ?? null
            readonly property bool shows: entry?.shows ?? false

            objectName: "activity" + index
            Layout.fillWidth: true
            implicitHeight: Math.max(Theme.rowHeight,
                                     implicitContentHeight + topPadding + bottomPadding)
            topPadding: Theme.space2
            bottomPadding: Theme.space2
            visible: entry !== null
            hoverEnabled: shows
            focusPolicy: shows ? Qt.StrongFocus : Qt.NoFocus
            Keys.onReturnPressed: event => { if (!event.isAutoRepeat) clicked() }
            Keys.onEnterPressed: event => { if (!event.isAutoRepeat) clicked() }
            onClicked: if (shows) list.chosen(entry.id)

            contentItem: RowLayout {
                spacing: Theme.space3

                Rectangle {
                    implicitWidth: Theme.chip
                    implicitHeight: Theme.chip
                    radius: Theme.radiusChip
                    color: Theme.subtle

                    Icon {
                        anchors.centerIn: parent
                        name: row.entry?.icon ?? ""
                        color: Theme.muted
                    }
                }

                ColumnLayout {
                    Layout.fillWidth: true
                    spacing: 0

                    Label {
                        objectName: "entryName"
                        Layout.fillWidth: true
                        text: row.entry?.name ?? ""
                        strong: true
                        elide: Text.ElideMiddle
                        Accessible.ignored: true
                    }

                    Label {
                        Layout.fillWidth: true
                        text: row.entry?.place ?? ""
                        textStyle: Theme.Caption
                        color: Theme.muted
                        elide: Text.ElideMiddle
                        Accessible.ignored: true
                    }

                    Label {
                        objectName: "entryUnder"
                        Layout.fillWidth: true
                        visible: list.compact
                        text: (row.entry?.action ?? "") + " · " + (row.entry?.time ?? "")
                        textStyle: Theme.Caption
                        color: Theme.muted
                        wrapMode: Text.Wrap
                        Accessible.ignored: true
                    }
                }

                Label {
                    Layout.preferredWidth: Theme.scaled(Theme.columnAction)
                    visible: !list.compact
                    text: row.entry?.action ?? ""
                    textStyle: Theme.Small
                    color: Theme.textSoft
                    wrapMode: Text.Wrap
                    Accessible.ignored: true
                }

                Label {
                    objectName: "entryTime"
                    Layout.preferredWidth: Theme.scaled(Theme.columnTime)
                    visible: !list.compact
                    text: row.entry?.time ?? ""
                    textStyle: Theme.Caption
                    tabular: true
                    color: Theme.muted
                    wrapMode: Text.Wrap
                    horizontalAlignment: Text.AlignRight
                    Accessible.ignored: true
                }
            }

            background: Rectangle {
                color: row.down ? Theme.pressedOverlay
                    : (row.hovered ? Theme.hoverOverlay : Theme.none)

                Rectangle {
                    width: parent.width
                    height: Theme.lineWidth
                    color: Theme.divider
                }

                FocusRing {
                    objectName: "focusRing"
                    target: row
                }
            }

            ToolTip {
                text: row.entry?.hint ?? ""
                visible: row.shows && (row.hovered || row.visualFocus)
            }

            Accessible.role: shows ? Accessible.Button : Accessible.ListItem
            Accessible.name: entry?.spoken ?? ""
            Accessible.description: entry?.hint ?? ""
        }
    }
}
