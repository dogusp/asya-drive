// The top of a page that an account's page leads to: the way back, and whose page it is. It stays
// while the page scrolls.
import QtQuick
import QtQuick.Layouts
import io.github.dogusp.AsyaDrive

Item {
    id: head

    // The account's name.
    required property string caption
    // Something of the page is scrolled away under it.
    property bool raised: false

    signal backRequested()

    implicitHeight: row.implicitHeight + 2 * Theme.space2

    RowLayout {
        id: row

        anchors.left: parent.left
        anchors.right: parent.right
        anchors.verticalCenter: parent.verticalCenter
        anchors.leftMargin: Theme.pagePaddingHorizontal - Theme.space2
        anchors.rightMargin: Theme.pagePaddingHorizontal
        spacing: Theme.space2

        IconButton {
            objectName: "back"
            iconName: "arrow-left"
            text: "Back (Esc)"
            Accessible.name: "Back"
            onClicked: head.backRequested()
        }

        Label {
            objectName: "caption"
            Layout.fillWidth: true
            text: head.caption
            textStyle: Theme.Caption
            color: Theme.muted
            elide: Text.ElideRight
        }
    }

    Rectangle {
        anchors.bottom: parent.bottom
        width: parent.width
        height: Theme.lineWidth
        color: Theme.line
        visible: head.raised
    }
}
