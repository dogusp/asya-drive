// Something that needs a look while everything else goes on (DESIGN §5.3, §12.11): a tinted strip
// with an icon, what is the matter, a command to run where one helps, and what can be done about it.
import QtQuick
import QtQuick.Layouts
import io.github.dogusp.AsyaDrive

Rectangle {
    id: banner

    // One of Theme.Tone.
    property int tone: Theme.Warning
    required property string iconName
    required property string words
    // A command for the user to run; empty for none.
    property string command
    // `{text, action, busy}`; without words there is no button.
    property var spec: null
    // Another one before it, where the banner has two ways to help; they stand under the words.
    property var first: null

    signal requested(string action)
    signal copyRequested()

    // Without room beside the words the button stands under them.
    readonly property bool compact: width < Theme.scaled(Theme.flowWidth) || another.wanted

    implicitHeight: grid.implicitHeight + 2 * Theme.space3
    radius: Theme.radiusCard
    color: Theme.toneTint(tone)
    border.color: Theme.toneLine(tone)
    border.width: Theme.lineWidth
    Accessible.role: Accessible.Grouping
    Accessible.name: words

    GridLayout {
        id: grid

        anchors.fill: parent
        anchors.margins: Theme.space3
        columns: banner.compact ? 2 : 3
        columnSpacing: Theme.space3
        rowSpacing: Theme.space2

        Icon {
            Layout.row: 0
            Layout.column: 0
            Layout.alignment: Qt.AlignTop
            name: banner.iconName
            size: Theme.icon
            color: Theme.toneColour(banner.tone)
        }

        Label {
            objectName: "bannerWords"
            Layout.row: 0
            Layout.column: 1
            Layout.fillWidth: true
            Layout.alignment: Qt.AlignVCenter
            words: banner.words
            wrapMode: Text.Wrap
        }

        GridLayout {
            Layout.row: banner.compact ? 2 : 0
            Layout.column: banner.compact ? 1 : 2
            Layout.alignment: banner.compact ? Qt.AlignLeft : Qt.AlignVCenter
            // Beside each other where there is room.
            columns: another.wanted && another.implicitWidth + button.implicitWidth + Theme.space2
                     > banner.width - Theme.icon - 3 * Theme.space3 ? 1 : 2
            columnSpacing: Theme.space2
            rowSpacing: Theme.space1

            ActionButton {
                id: another

                objectName: "bannerFirst"
                variant: Button.Quiet
                spec: banner.first
                onRequested: action => banner.requested(action)
            }

            ActionButton {
                id: button

                objectName: "bannerButton"
                variant: Button.Quiet
                spec: banner.spec
                onRequested: action => banner.requested(action)
            }
        }

        CommandBox {
            objectName: "bannerCommand"
            Layout.row: 1
            Layout.column: 1
            Layout.columnSpan: banner.compact ? 1 : 2
            Layout.fillWidth: true
            visible: command !== ""
            command: banner.command
            onCopyRequested: banner.copyRequested()
        }
    }
}
