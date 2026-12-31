// A row of a card in Settings › Accounts (DESIGN §9.4): what it is about at the left, and what stands there beside it,
// or under it where there is no room.
import QtQuick
import QtQuick.Layouts
import io.github.dogusp.AsyaDrive

GridLayout {
    id: row

    required property string label
    property string description
    // How wide the card is: its rows line up.
    required property real sheetWidth
    readonly property bool narrow: sheetWidth < Theme.flowWidth

    Layout.fillWidth: true
    Layout.margins: Theme.space4
    Layout.minimumHeight: Theme.scaled(Theme.settingsRowMin) - 2 * Theme.space4
    columns: narrow ? 1 : 2
    columnSpacing: Theme.space5
    rowSpacing: Theme.space2

    ColumnLayout {
        // At least that much too: a long text beside it would take from it, and the rows would not line up.
        Layout.minimumWidth: row.narrow ? 0 : row.sheetWidth / 3
        Layout.preferredWidth: row.narrow ? -1 : row.sheetWidth / 3
        Layout.maximumWidth: row.narrow ? Infinity : row.sheetWidth / 3
        Layout.alignment: Qt.AlignTop
        spacing: 0

        Label {
            Layout.fillWidth: true
            text: row.label
            strong: true
            wrapMode: Text.Wrap
        }

        Label {
            Layout.fillWidth: true
            visible: text !== ""
            words: row.description
            textStyle: Theme.Caption
            color: Theme.muted
            wrapMode: Text.Wrap
        }
    }
}
