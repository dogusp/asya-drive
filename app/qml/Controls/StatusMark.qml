// How an account or a library is, at the right of its row in the sidebar (DESIGN §22.2). Each state has a
// shape of its own, as colour alone tells nobody one: a disc for up to date, a ring for work under way, two bars
// for paused, "!" for what needs attention, a hollow disc for what waits.
import QtQuick
import io.github.dogusp.AsyaDrive

Item {
    id: mark

    // The shape's name: `Mark` in app/src/accounts/view.rs. One that is not known waits.
    required property string shape
    // A tone's name.
    required property string dot
    readonly property color color: Theme.toneColour(Theme.toneNamed(dot))
    readonly property bool round: shape !== "paused" && shape !== "attention"

    implicitWidth: Theme.statusMark
    implicitHeight: Theme.statusMark
    Accessible.ignored: true

    Rectangle {
        objectName: "round"
        anchors.centerIn: parent
        visible: mark.round
        // The ring is larger than the hollow disc, so the two differ without their colours.
        width: mark.shape === "working" ? Theme.statusMark : Theme.statusDot
        height: width
        radius: width / 2
        color: mark.shape === "done" ? mark.color : Theme.none
        border.color: mark.color
        border.width: mark.shape === "working" ? Theme.statusMarkStroke : Theme.lineWidth
    }

    Row {
        objectName: "bars"
        anchors.centerIn: parent
        visible: mark.shape === "paused"
        spacing: Theme.statusMarkStroke

        Repeater {
            model: 2

            Rectangle {
                width: Theme.statusMarkStroke
                height: Theme.statusDot
                color: mark.color
            }
        }
    }

    Column {
        objectName: "exclamation"
        anchors.centerIn: parent
        visible: mark.shape === "attention"
        spacing: Theme.statusMarkStroke

        Rectangle {
            width: Theme.statusMarkStroke
            height: Theme.statusDot
            color: mark.color
        }

        Rectangle {
            width: Theme.statusMarkStroke
            height: Theme.statusMarkStroke
            color: mark.color
        }
    }
}
