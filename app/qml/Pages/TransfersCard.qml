// What is on its way right now (DESIGN §5.7): the first files with their bars, and how many more
// there are. It takes the place of the Folder and Storage cards while files move.
import QtQuick
import QtQuick.Layouts
import io.github.dogusp.AsyaDrive

Card {
    id: card

    // `TransfersView` in app/src/accounts/view.rs.
    required property var transfers
    readonly property int shown: transfers.rows.length
    // The rows there can be. They stay while the files in them change, which they do twice a second.
    readonly property int most: 3

    // The button beside a file that downloads because it was opened.
    signal stopRequested(string fetch)
    // The file whose button had the keyboard has left.
    signal departed(int reason)

    // The files change places twice a second: the keyboard goes with the file whose button has it, so that no key
    // stops another one.
    function seek(fetch, reason) {
        let found = null
        for (let row = 0; row < rows.count; ++row) {
            const button = rows.itemAt(row).stopButton
            button.mine = ""
            if (button.wanted && button.fetch === fetch)
                found = button
        }
        if (found) {
            found.mine = fetch
            found.forceActiveFocus(reason)
        } else {
            card.departed(reason)
        }
    }

    Accessible.role: Accessible.Grouping
    Accessible.name: "Transfers"

    Label {
        text: "Transfers"
        textStyle: Theme.Caption
        strong: true
        color: Theme.muted
        // The group says it.
        Accessible.ignored: true
    }

    Repeater {
        id: rows

        model: card.most

        ColumnLayout {
            id: transfer

            required property int index
            readonly property var file: card.transfers.rows[index] ?? null
            readonly property alias stopButton: stopButton

            objectName: "transfer" + index
            Layout.fillWidth: true
            Layout.topMargin: index > 0 ? Theme.space1 : 0
            visible: file !== null
            spacing: Theme.space1

            RowLayout {
                Layout.fillWidth: true
                spacing: Theme.space3

                // Which way it goes; the bar says it in words.
                Icon {
                    objectName: "direction"
                    name: transfer.file?.icon ?? ""
                    color: Theme.muted
                }

                Label {
                    Layout.fillWidth: true
                    text: transfer.file?.name ?? ""
                    textStyle: Theme.Small
                    strong: true
                    elide: Text.ElideMiddle
                    // The bar says the name, too.
                    Accessible.ignored: true
                }

                Label {
                    objectName: "figure"
                    text: transfer.file?.figure ?? ""
                    textStyle: Theme.Small
                    tabular: true
                    color: Theme.muted
                    Accessible.ignored: true
                }

                IconButton {
                    id: stopButton

                    // The number of the download beside it; empty for a file that can't be stopped.
                    readonly property string fetch: transfer.file?.fetch ?? ""
                    readonly property bool wanted: fetch !== ""
                    // The one that had the keyboard, and the one that was pressed: by the time the button is let
                    // go another file may stand here.
                    property string mine
                    property string meant

                    objectName: "stopFetch"
                    visible: wanted
                    iconName: "x"
                    text: transfer.file?.stop ?? ""

                    // Not in the middle of a press, which would end without a click.
                    function follow() {
                        if (mine !== "" && fetch !== mine && !pressed)
                            Qt.callLater(card.seek, mine, focusReason)
                    }

                    onActiveFocusChanged: {
                        if (activeFocus)
                            mine = fetch
                        else if (fetch === mine)
                            mine = ""
                        else
                            follow()
                    }
                    onFetchChanged: follow()
                    onPressedChanged: if (!pressed) follow()
                    onPressed: meant = fetch
                    onCanceled: meant = ""
                    onClicked: {
                        const file = meant !== "" ? meant : (mine !== "" ? mine : fetch)
                        meant = ""
                        if (file !== "")
                            card.stopRequested(file)
                    }
                }
            }

            Label {
                objectName: "openedBy"
                Layout.fillWidth: true
                visible: text !== ""
                text: transfer.file?.by ?? ""
                textStyle: Theme.Caption
                color: Theme.muted
                elide: Text.ElideRight
            }

            ProgressBar {
                Layout.fillWidth: true
                name: transfer.file?.spoken ?? ""
                description: transfer.file?.figure ?? ""
                value: transfer.file?.filled ?? 0
            }
        }
    }

    Label {
        objectName: "moreTransfers"
        Layout.fillWidth: true
        visible: text !== ""
        text: card.transfers.more
        textStyle: Theme.Caption
        color: Theme.muted
    }
}
