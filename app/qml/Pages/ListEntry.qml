// A row of a long list (DESIGN §10.6, §5.1, §6): a heading, a group of files, a file, something that
// was done, a file that changed in two places, or the place where more is being read. `ListRow` in
// app/src/accounts/view.rs says which.
//
// The current row is the list's one stop for Tab, with its buttons after it. Its first line, the
// face, opens and closes it, or shows its file.
import QtQuick
import QtQuick.Layouts
import QtQuick.Templates as T
import io.github.dogusp.AsyaDrive

FocusScope {
    id: row

    required property int index
    required property var entry
    // The keyboard comes to this row.
    property bool current: false
    // Without room for columns, they stand under the name.
    property bool compact: false

    readonly property string kind: entry.kind
    readonly property bool heading: kind === "section"
    readonly property bool group: kind === "group"
    readonly property bool conflict: kind === "conflict"
    // The keyboard can stop here (`RowKind::stops`).
    readonly property bool stops: !heading && kind !== "reading"
    // Space, Enter and a click do something.
    readonly property bool acts: entry.opens || entry.shows
    readonly property bool columns: !compact && (entry.action !== "" || entry.figure !== "")
    // Several buttons, or one without room beside the text, stand under it.
    readonly property bool below: entry.more.length > 0 || (compact && button.wanted)

    // The row opens or closes.
    signal opened()
    // Its button.
    signal pressed()
    // One of its other buttons.
    signal asked(string action)
    // A button of the card of a conflict, by the name of its action, for the versions that were seen.
    signal decided(string action, string seen)
    // **Show in folder**, or the files that stayed.
    signal shown()
    // **Copy the path** of its place in the trash.
    signal copied()
    // **Copy details**.
    signal detailsCopied()
    // The focus came into the row, or a click did.
    signal chosen()
    // The keyboard came into the row, which may be scrolled away.
    signal reached()

    // Where the keyboard comes to; the row's buttons follow it.
    readonly property Item stop: card.item ?? face

    function take(reason) {
        stop.forceActiveFocus(reason)
    }

    onActiveFocusChanged: {
        if (!activeFocus)
            return
        chosen()
        // A row that moved under a click would lose it.
        if (Window.activeFocusItem?.focusReason !== Qt.MouseFocusReason)
            reached()
    }
    implicitHeight: body.implicitHeight

    ColumnLayout {
        id: body

        x: Theme.pagePaddingHorizontal
        width: row.width - 2 * x
        spacing: 0

        Loader {
            id: card

            objectName: "cardLoader"
            Layout.fillWidth: true
            Layout.bottomMargin: active ? Theme.space4 : 0
            active: row.conflict
            visible: active

            sourceComponent: ConflictCard {
                entry: row.entry
                current: row.current
                compact: row.compact
                onRequested: (action, seen) => row.decided(action, seen)
            }
        }

        GridLayout {
            Layout.fillWidth: true
            visible: !row.conflict
            Layout.topMargin: row.heading && row.index > 0 ? Theme.space5 : 0
            columns: 3
            columnSpacing: Theme.space2
            rowSpacing: 0

            T.AbstractButton {
                id: face

                objectName: "face"
                Layout.row: 0
                Layout.column: 0
                // The buttons under it would share their width among the empty columns.
                Layout.columnSpan: !row.below ? 1 : (showFile.visible ? 2 : 3)
                Layout.fillWidth: true
                implicitHeight: Math.max(row.heading ? 0 : Theme.rowHeight,
                                         implicitContentHeight + topPadding + bottomPadding)
                topPadding: Theme.space2
                bottomPadding: Theme.space2
                leftPadding: row.kind === "file" ? Theme.space6 : 0
                focus: true
                focusPolicy: !row.stops ? Qt.NoFocus
                    // Qt lets no item give up its stop while it has the keyboard; so it is below too.
                    : (row.current || activeFocus ? Qt.StrongFocus : Qt.ClickFocus)
                hoverEnabled: row.acts
                onPressed: if (row.stops) row.chosen()
                onClicked: {
                    if (row.entry.opens)
                        row.opened()
                    else if (row.entry.shows)
                        row.shown()
                }
                Keys.onReturnPressed: event => { if (!event.isAutoRepeat) clicked() }
                Keys.onEnterPressed: event => { if (!event.isAutoRepeat) clicked() }

                contentItem: RowLayout {
                    spacing: Theme.space3

                    Icon {
                        objectName: "chevron"
                        Layout.alignment: Qt.AlignTop
                        Layout.topMargin: Theme.space1 / 2
                        visible: row.entry.opens
                        name: "chevron-right"
                        rotation: row.entry.opened ? Theme.chevronOpen : 0

                        Behavior on rotation {
                            enabled: !Theme.reducedMotion
                            NumberAnimation { duration: Theme.base; easing.type: Theme.easeOut }
                        }
                    }

                    Spinner {
                        size: Theme.spinnerSmall
                        color: Theme.muted
                        visible: row.kind === "reading"
                    }

                    Rectangle {
                        implicitWidth: Theme.chip
                        implicitHeight: Theme.chip
                        visible: row.entry.icon !== ""
                        radius: Theme.radiusChip
                        color: Theme.subtle

                        Icon {
                            anchors.centerIn: parent
                            name: row.entry.icon
                            color: Theme.muted
                        }
                    }

                    ColumnLayout {
                        Layout.fillWidth: true
                        spacing: 0

                        Label {
                            objectName: "title"

                            readonly property bool named:
                                ["file", "entry", "stopFile"].includes(row.kind)

                            Layout.fillWidth: true
                            words: row.kind === "reading" ? row.entry.spoken : row.entry.title
                            textStyle: row.heading ? Theme.Heading : Theme.Body
                            strong: !["reading", "failed", "note"].includes(row.kind)
                            color: row.kind === "reading" ? Theme.muted : Theme.text
                            // Names of files are cut in the middle; the app's own words are not.
                            wrapMode: named ? Text.NoWrap : Text.Wrap
                            elide: named ? Text.ElideMiddle : Text.ElideNone
                            Accessible.ignored: true
                        }

                        Label {
                            objectName: "text"
                            Layout.fillWidth: true
                            visible: text !== ""
                            words: row.entry.text
                            textStyle: Theme.Caption
                            color: Theme.muted
                            wrapMode: row.group ? Text.Wrap : Text.NoWrap
                            elide: row.group ? Text.ElideNone : Text.ElideMiddle
                            Accessible.ignored: true
                        }

                        Label {
                            objectName: "reason"
                            Layout.fillWidth: true
                            visible: text !== ""
                            words: row.entry.reason
                            textStyle: Theme.Caption
                            color: Theme.textSoft
                            wrapMode: Text.Wrap
                            Accessible.ignored: true
                        }

                        Label {
                            objectName: "under"
                            Layout.fillWidth: true
                            visible: row.compact && text !== ""
                            text: [row.entry.action, row.entry.figure].filter(part => part)
                                .join(" · ")
                            textStyle: Theme.Caption
                            color: Theme.muted
                            wrapMode: Text.Wrap
                            Accessible.ignored: true
                        }
                    }

                    Label {
                        objectName: "action"
                        Layout.preferredWidth: Theme.scaled(row.kind === "stopFile"
                                                            ? Theme.columnFolder
                                                            : Theme.columnAction)
                        visible: row.columns
                        text: row.entry.action
                        textStyle: Theme.Small
                        color: Theme.textSoft
                        wrapMode: row.kind === "stopFile" ? Text.NoWrap : Text.Wrap
                        elide: row.kind === "stopFile" ? Text.ElideMiddle : Text.ElideNone
                        Accessible.ignored: true
                    }

                    Label {
                        objectName: "figure"
                        Layout.preferredWidth: Theme.scaled(row.kind === "stopFile"
                                                            ? Theme.columnSize : Theme.columnTime)
                        visible: row.columns
                        text: row.entry.figure
                        textStyle: Theme.Caption
                        tabular: true
                        color: Theme.muted
                        wrapMode: Text.Wrap
                        horizontalAlignment: Text.AlignRight
                        Accessible.ignored: true
                    }
                }

                background: Rectangle {
                    color: !row.acts ? Theme.none
                        : (face.down ? Theme.pressedOverlay
                                     : (face.hovered ? Theme.hoverOverlay : Theme.none))

                    Rectangle {
                        width: parent.width
                        height: Theme.lineWidth
                        color: Theme.divider
                        visible: !row.heading
                    }

                    FocusRing {
                        objectName: "focusRing"
                        target: face
                        inside: true
                    }
                }

                ToolTip {
                    text: row.entry.hint
                    visible: row.entry.shows && !row.entry.opens
                             && (face.hovered || face.visualFocus)
                }

                Accessible.role: row.heading ? Accessible.Heading
                    : (row.acts ? Accessible.Button : Accessible.ListItem)
                Accessible.name: row.group ? row.entry.title : row.entry.spoken
                Accessible.description: row.group ? row.entry.text
                    : (row.entry.opens ? "" : row.entry.hint)

                Expandable {
                    target: face
                    expandable: row.entry.opens
                    expanded: row.entry.opened
                }
            }

            Flow {
                objectName: "rowButtons"
                Layout.row: row.below ? 1 : 0
                Layout.column: row.below ? 0 : 1
                Layout.columnSpan: row.below ? 3 : 1
                Layout.fillWidth: row.below
                Layout.preferredWidth: row.below ? -1 : Math.ceil(button.implicitWidth)
                Layout.leftMargin: row.below && row.kind === "file" ? Theme.space6 : 0
                Layout.bottomMargin: row.below ? Theme.space2 : 0
                visible: button.wanted || row.entry.more.length > 0
                spacing: Theme.space2

                ActionButton {
                    id: button

                    objectName: "rowButton"
                    focusPolicy: row.current || activeFocus ? Qt.StrongFocus : Qt.ClickFocus
                    spec: row.entry.button
                    Accessible.description: busy ? "Working" : row.entry.title
                    // The row keeps the keyboard when its button goes.
                    onVisibleChanged: if (!wanted && activeFocus) row.take(Qt.TabFocusReason)
                    onRequested: row.pressed()
                }

                Repeater {
                    // By their number, so the one that was pressed keeps the focus.
                    model: row.entry.more.length

                    ActionButton {
                        required property int index

                        objectName: "more" + index
                        variant: Button.Quiet
                        focusPolicy: row.current || activeFocus ? Qt.StrongFocus : Qt.ClickFocus
                        spec: row.entry.more[index] ?? null
                        Accessible.description: busy ? "Working" : row.entry.title
                        onRequested: action => row.asked(action)
                    }
                }
            }

            IconButton {
                id: showFile

                objectName: "showFile"
                Layout.row: 0
                Layout.column: 2
                // Where the face shows it already, a second way to it would only be one more stop.
                visible: row.entry.shows && row.entry.opens
                focusPolicy: row.current || activeFocus ? Qt.StrongFocus : Qt.ClickFocus
                iconName: "folder"
                text: "Show in folder"
                Accessible.description: row.entry.title
                onClicked: row.shown()
            }
        }

        // Where it is in the trash, to read and to copy.
        Loader {
            Layout.fillWidth: true
            Layout.leftMargin: Theme.space6
            Layout.bottomMargin: Theme.space2
            active: row.entry.path !== ""
            visible: active

            sourceComponent: RowLayout {
                spacing: Theme.space2

                Label {
                    objectName: "path"
                    Layout.fillWidth: true
                    text: row.entry.path
                    textStyle: Theme.Caption
                    color: Theme.textSoft
                    wrapMode: Text.WrapAnywhere
                }

                IconButton {
                    objectName: "copyPath"
                    focusPolicy: row.current || activeFocus ? Qt.StrongFocus : Qt.ClickFocus
                    iconName: "copy"
                    text: "Copy the path"
                    onClicked: row.copied()
                }
            }
        }

        Loader {
            Layout.fillWidth: true
            Layout.leftMargin: Theme.space6
            Layout.bottomMargin: Theme.space2
            active: row.entry.details !== ""
            visible: active

            sourceComponent: DetailsBox {
                text: row.entry.details
                onCopyRequested: row.detailsCopied()
            }
        }
    }
}
