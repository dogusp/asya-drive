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
        model: card.most

        ColumnLayout {
            id: transfer

            required property int index
            readonly property var file: card.transfers.rows[index] ?? null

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
