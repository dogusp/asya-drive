// The card of a file that changed in two places (DESIGN §10.1): its name, both versions side by side
// with what can be done with each, and **Keep both**. `ConflictView` in app/src/accounts/view.rs.
//
// The card is one stop for the arrow keys, with its buttons after it for Tab.
import QtQuick
import QtQuick.Layouts
import io.github.dogusp.AsyaDrive

Rectangle {
    id: card

    // The row: `{icon, title, text, spoken, conflict}`.
    required property var entry
    // The keyboard comes to this card.
    property bool current: false
    // The versions stand under each other.
    property bool compact: false

    readonly property var conflict: entry.conflict
    readonly property bool visualFocus: activeFocus

    // The versions the user has had the time to see (`ConflictView::stamp`). When the card is read again
    // with others just before a click, that click is still about these: the background service refuses it
    // and the card says why. A file that keeps changing is never decided by chance.
    property string seen
    readonly property string stamp: conflict.stamp
    // How long that takes.
    property int settling: Theme.keyGuard

    Component.onCompleted: seen = stamp
    onStampChanged: seeing.restart()

    Timer {
        id: seeing

        interval: card.settling
        onTriggered: card.seen = card.stamp
    }

    // One of its buttons, by the name of its action, for the versions that were seen.
    signal requested(string action, string seen)

    objectName: "conflictCard"
    // Qt lets no item give up its stop while it has the keyboard.
    activeFocusOnTab: current || activeFocus
    implicitHeight: column.implicitHeight + 2 * Theme.space4
    radius: Theme.radiusCard
    color: Theme.surface
    border.color: Theme.line
    border.width: Theme.lineWidth

    Accessible.role: Accessible.Grouping
    Accessible.name: entry.spoken
    Accessible.description: conflict.line.text
    Accessible.focusable: true

    FocusRing {
        objectName: "cardRing"
        target: card
        targetRadius: card.radius
        inside: true
    }

    // A button of the card. One that goes while the keyboard is on it leaves it to the card.
    component Choice: ActionButton {
        // It decides, and waits for **Keep both for all**. It keeps the focus: disabled, it would lose it.
        property bool decides: true
        readonly property bool held: decides && card.conflict.held

        focusPolicy: card.current || activeFocus ? Qt.StrongFocus : Qt.ClickFocus
        opacity: held ? Theme.disabledOpacity : 1
        Accessible.description: busy ? "Working" : (held ? "Waits until both are kept for all" : "")
        onVisibleChanged: {
            if (!wanted && activeFocus)
                card.forceActiveFocus(Qt.TabFocusReason)
        }
        onRequested: action => card.requested(action, card.seen)
    }

    ColumnLayout {
        id: column

        x: Theme.space4
        y: Theme.space4
        width: parent.width - 2 * x
        spacing: Theme.space3

        RowLayout {
            Layout.fillWidth: true
            spacing: Theme.space3

            Rectangle {
                Layout.alignment: Qt.AlignTop
                implicitWidth: Theme.chip
                implicitHeight: Theme.chip
                radius: Theme.radiusChip
                color: Theme.subtle

                Icon {
                    anchors.centerIn: parent
                    name: card.entry.icon
                    color: Theme.muted
                }
            }

            GridLayout {
                Layout.fillWidth: true
                columns: card.compact ? 1 : 2
                columnSpacing: Theme.space3
                rowSpacing: 0

                Label {
                    objectName: "cardTitle"
                    Layout.fillWidth: true
                    text: card.entry.title
                    textStyle: Theme.Heading
                    elide: Text.ElideMiddle
                    Accessible.ignored: true
                }

                Label {
                    objectName: "cardPlace"
                    Layout.fillWidth: card.compact
                    Layout.maximumWidth: card.compact ? -1 : Math.floor(column.width / 2)
                    text: card.entry.text
                    textStyle: Theme.Caption
                    color: Theme.muted
                    elide: Text.ElideMiddle
                    Accessible.ignored: true
                }
            }
        }

        GridLayout {
            Layout.fillWidth: true
            columns: card.compact ? 1 : 2
            columnSpacing: Theme.space3
            rowSpacing: Theme.space3
            uniformCellWidths: true

            Repeater {
                // The drive's version and this computer's. Their places stay, and with them the focus.
                model: card.conflict.versions.length

                Rectangle {
                    id: side

                    required property int index
                    readonly property var version: card.conflict.versions[index]

                    objectName: "version" + index
                    Layout.fillWidth: true
                    Layout.fillHeight: true
                    implicitHeight: facts.implicitHeight + 2 * Theme.space3
                    radius: Theme.radiusControl
                    color: Theme.none
                    border.color: Theme.line
                    border.width: Theme.lineWidth
                    Accessible.role: Accessible.Grouping
                    Accessible.name: version.label

                    ColumnLayout {
                        id: facts

                        anchors.left: parent.left
                        anchors.right: parent.right
                        anchors.top: parent.top
                        anchors.bottom: parent.bottom
                        anchors.margins: Theme.space3
                        spacing: Theme.space1

                        Label {
                            objectName: "versionLabel"
                            Layout.fillWidth: true
                            text: side.version.label
                            textStyle: Theme.Caption
                            strong: true
                            color: Theme.muted
                            wrapMode: Text.Wrap
                        }

                        Label {
                            objectName: "versionName"
                            Layout.fillWidth: true
                            text: side.version.name
                            elide: Text.ElideMiddle
                        }

                        Label {
                            objectName: "versionChanged"
                            Layout.fillWidth: true
                            text: side.version.changed
                            textStyle: Theme.Caption
                            color: Theme.muted
                            wrapMode: Text.Wrap
                        }

                        Label {
                            objectName: "versionSize"
                            Layout.fillWidth: true
                            text: side.version.size
                            textStyle: Theme.Caption
                            tabular: true
                            color: Theme.muted
                        }

                        Item {
                            Layout.fillHeight: true
                        }

                        Flow {
                            Layout.fillWidth: true
                            Layout.topMargin: Theme.space1
                            spacing: Theme.space2

                            Choice {
                                objectName: "show" + side.index
                                decides: false
                                spec: side.version.show
                                Accessible.name: side.version.showName
                            }

                            Choice {
                                objectName: "keep" + side.index
                                variant: Button.Quiet
                                spec: side.version.keep
                                Accessible.name: side.version.keepName
                            }
                        }
                    }
                }
            }
        }

        FoundLine {
            objectName: "cardLine"
            what: card.conflict.line
        }

        Choice {
            objectName: "keepBoth"
            Layout.alignment: Qt.AlignRight
            spec: card.conflict.both
        }
    }
}
