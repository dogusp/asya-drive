// One of the three things to do for a Google client (DESIGN §18.3): its number, what it is, how, and
// its buttons under that. In the help of Settings it has no buttons that change anything (§18.7).
import QtQuick
import QtQuick.Layouts
import io.github.dogusp.AsyaDrive

Rectangle {
    id: card

    required property int number
    required property string heading
    required property string words
    // Its page was opened. What happened there nobody can say, so it never reads "Done".
    property bool opened: false
    default property alias actions: column.data

    implicitHeight: row.implicitHeight + 2 * Theme.space4
    color: Theme.surface
    radius: Theme.radiusCard
    border.color: Theme.line
    border.width: Theme.lineWidth
    Accessible.role: Accessible.Grouping
    Accessible.name: "Task " + number + " of 3: " + heading
    Accessible.description: opened ? "Opened" : ""

    RowLayout {
        id: row

        anchors.fill: parent
        anchors.margins: Theme.space4
        spacing: Theme.space3

        Rectangle {
            Layout.alignment: Qt.AlignTop
            implicitWidth: Theme.scaled(Theme.chip)
            implicitHeight: implicitWidth
            radius: width / 2
            color: Theme.subtle

            Label {
                anchors.centerIn: parent
                text: card.number
                textStyle: Theme.Small
                strong: true
                color: Theme.textSoft
                Accessible.ignored: true
            }
        }

        ColumnLayout {
            id: column

            Layout.fillWidth: true
            Layout.alignment: Qt.AlignTop
            spacing: Theme.space2

            RowLayout {
                Layout.fillWidth: true
                spacing: Theme.space2

                Label {
                    Layout.fillWidth: true
                    words: card.heading
                    textStyle: Theme.Heading
                    wrapMode: Text.Wrap
                    Accessible.role: Accessible.Heading
                }

                Label {
                    objectName: "opened"
                    visible: card.opened
                    text: "Opened"
                    textStyle: Theme.Caption
                    color: Theme.muted
                }
            }

            Label {
                objectName: "taskWords"
                Layout.fillWidth: true
                words: card.words
                textStyle: Theme.Small
                color: Theme.textSoft
                wrapMode: Text.Wrap
            }
        }
    }
}
