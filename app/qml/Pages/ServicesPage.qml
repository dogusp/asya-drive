// The first page of adding an account where there are several services (DESIGN §18.2): which one. The
// rows are one stop for Tab, with Up and Down inside.
import QtQuick
import QtQuick.Layouts
import QtQuick.Templates as T
import io.github.dogusp.AsyaDrive

FocusScope {
    id: page

    required property QtObject accounts
    // `ServicesView` in app/src/accounts/view.rs.
    readonly property var rows: accounts.services.rows
    readonly property string title: "Which drive do you want to add?"
    // How much of the page a toast covers, above the bar at the bottom.
    property real covered: 0
    readonly property alias bottomBar: bar
    // The row Tab stops at.
    property int currentRow: 0

    Accessible.role: Accessible.Pane
    Accessible.name: title

    // Sent with every announcement, as it is made.
    signal announced(string text)

    Component.onCompleted: {
        // Back here, the service that was chosen.
        currentRow = Math.max(0, rows.findIndex(row => row.chosen))
        Qt.callLater(page.open)
    }

    function open() {
        if (!page.parent)
            return
        page.Accessible.announce(title)
        page.announced(title)
    }

    // Gives the keyboard focus to the row.
    function land(reason) {
        const row = list.itemAt(currentRow)
        if (!row)
            bar.cancelButton.forceActiveFocus(reason)
        else
            row.forceActiveFocus(reason)
        return true
    }

    function move(step) {
        const next = currentRow + step
        if (next < 0 || next >= list.count)
            return
        currentRow = next
        list.itemAt(next).forceActiveFocus(step > 0 ? Qt.TabFocusReason : Qt.BacktabFocusReason)
    }

    function scrollPage(direction) {
        scroller.scrollPage(direction)
    }

    ScrollArea {
        id: scroller

        objectName: "scroller"
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.top: parent.top
        anchors.bottom: bar.top
        columnWidth: Theme.flowWidth
        paddingTop: Theme.flowTopOffset
        covered: page.covered

        Label {
            objectName: "servicesTitle"
            Layout.fillWidth: true
            text: page.title
            textStyle: Theme.Title
            wrapMode: Text.Wrap
            Accessible.role: Accessible.Heading
        }

        Rectangle {
            Layout.fillWidth: true
            implicitHeight: column.implicitHeight
            color: Theme.surface
            radius: Theme.radiusCard
            border.color: Theme.line
            border.width: Theme.lineWidth
            Accessible.role: Accessible.List
            Accessible.name: page.title

            Column {
                id: column

                width: parent.width

                Repeater {
                    id: list

                    model: page.rows.length

                    T.AbstractButton {
                        id: row

                        required property int index
                        readonly property var service: page.rows[index] ?? null
                        readonly property bool known: service?.known ?? false

                        objectName: "service" + index
                        width: column.width
                        implicitHeight: Math.max(Theme.scaled(Theme.rowHeight),
                                                 implicitContentHeight + topPadding + bottomPadding)
                        leftPadding: Theme.space4
                        rightPadding: Theme.space4
                        topPadding: Theme.space3
                        bottomPadding: Theme.space3
                        text: service?.name ?? ""
                        hoverEnabled: true
                        // Qt lets no item give up its stop while it has the keyboard.
                        focusPolicy: index === page.currentRow || activeFocus
                            ? Qt.StrongFocus : Qt.ClickFocus
                        onActiveFocusChanged: if (activeFocus) page.currentRow = index
                        // One this window does not know stays there, and says why.
                        onClicked: if (known) page.accounts.chooseService(service.key)

                        Keys.onReturnPressed: event => { if (!event.isAutoRepeat) clicked() }
                        Keys.onEnterPressed: event => { if (!event.isAutoRepeat) clicked() }
                        Keys.onUpPressed: page.move(-1)
                        Keys.onDownPressed: page.move(1)

                        contentItem: RowLayout {
                            spacing: Theme.space3

                            Rectangle {
                                implicitWidth: Theme.chip
                                implicitHeight: Theme.chip
                                radius: Theme.radiusChip
                                color: Theme.subtle
                                opacity: row.known ? 1 : Theme.disabledOpacity

                                Icon {
                                    anchors.centerIn: parent
                                    name: "cloud"
                                }
                            }

                            ColumnLayout {
                                Layout.fillWidth: true
                                spacing: 0

                                Label {
                                    Layout.fillWidth: true
                                    text: row.text
                                    strong: true
                                    color: row.known ? Theme.text : Theme.muted
                                    wrapMode: Text.Wrap
                                    Accessible.ignored: true
                                }

                                Label {
                                    objectName: "caption"
                                    Layout.fillWidth: true
                                    text: row.service?.caption ?? ""
                                    textStyle: Theme.Caption
                                    color: Theme.muted
                                    wrapMode: Text.Wrap
                                    Accessible.ignored: true
                                }
                            }

                            Icon {
                                visible: row.known
                                name: "chevron-right"
                                color: Theme.muted
                            }
                        }

                        background: Rectangle {
                            radius: Theme.radiusCard
                            color: !row.known ? Theme.none
                                : (row.down ? Theme.pressedOverlay
                                   : (row.hovered ? Theme.hoverOverlay : Theme.none))

                            Rectangle {
                                width: parent.width
                                height: Theme.lineWidth
                                visible: row.index > 0
                                color: Theme.divider
                            }

                            FocusRing {
                                objectName: "focusRing"
                                target: row
                                targetRadius: Theme.radiusCard
                                inside: true
                            }
                        }

                        Accessible.role: Accessible.Button
                        Accessible.name: text
                        Accessible.description: service?.caption ?? ""
                    }
                }
            }
        }
    }

    FlowBar {
        id: bar

        anchors.left: parent.left
        anchors.right: parent.right
        anchors.bottom: parent.bottom
        onRequested: action => page.accounts.act(action)
    }
}
