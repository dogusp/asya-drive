// The question of a safety stop (DESIGN §6): what would go, how much, the first files, and the
// answers there are. The focus starts on the page's heading, never on an answer, and for a moment
// after another stop came no answer is taken: none is given by a key or click meant for something
// else.
import QtQuick
import QtQuick.Layouts
import io.github.dogusp.AsyaDrive

FocusScope {
    id: page

    required property QtObject accounts
    // `StopView` in app/src/accounts/view.rs.
    readonly property var stop: accounts.stop
    // How much of the page's bottom a toast covers.
    property real covered: 0
    // The window was activated a moment ago.
    property bool keysHeld: false
    // The stop on the page is new to the user.
    readonly property bool guarded: guard.running
    readonly property bool compact: width - 2 * Theme.pagePaddingHorizontal
                                    < Theme.scaled(Theme.flowWidth)
    readonly property bool recommends: stop.cards.some(card => card.recommended)

    Accessible.role: Accessible.Pane
    Accessible.name: stop.caption + ": " + stop.title

    // Sent with every announcement, as it is made.
    signal announced(string text)

    function say(text) {
        page.Accessible.announce(text)
        page.announced(text)
    }

    property string saidStop
    property string saidNote

    Component.onCompleted: Qt.callLater(page.announce)
    onStopChanged: Qt.callLater(page.announce)

    // What is asked, whenever it is something else, with what went differently before it.
    function announce() {
        // A page that was just taken away has no parent.
        if (!page.parent)
            return
        const asked = [stop.id, stop.title, stop.body].join("\n")
        const parts = []
        if (stop.note !== saidNote)
            parts.push(stop.note)
        if (asked !== saidStop)
            parts.push((saidStop === "" ? page.Accessible.name : stop.title) + ".", stop.body)
        saidNote = stop.note
        saidStop = asked
        const text = parts.filter(part => part).join(" ")
        if (text !== "")
            page.say(text)
    }

    // What the cards ask. An answer that was lost brings those of the same stop back.
    readonly property string asks: stop.answered ? "" : stop.id
    // How long no answer is taken then.
    property int settling: Theme.keyGuard
    onAsksChanged: guard.restart()

    Timer {
        id: guard

        interval: page.settling
        running: true
    }

    function answer(choice) {
        if (!page.guarded)
            page.accounts.answerStop(page.stop.id, choice)
    }

    function land(reason) {
        heading.byMouse = reason === Qt.MouseFocusReason
        heading.forceActiveFocus(reason)
        return true
    }

    function enter(reason) {
        land(reason)
    }

    function scrollPage(direction) {
        scroller.scrollPage(direction)
    }

    PageHead {
        id: head

        anchors.left: parent.left
        anchors.right: parent.right
        anchors.top: parent.top
        caption: page.stop.caption
        raised: !scroller.atYBeginning
        onBackRequested: page.accounts.act("back")
    }

    ScrollArea {
        id: scroller

        objectName: "scroller"
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.top: head.bottom
        anchors.bottom: parent.bottom
        paddingTop: Theme.space2
        covered: page.covered
        spacing: Theme.space5

        Banner {
            objectName: "note"
            Layout.fillWidth: true
            visible: words !== ""
            tone: Theme.Accent
            iconName: "circle-exclamation-point"
            words: page.stop.note
        }

        Item {
            id: heading

            // Where the page starts; it does nothing but say what is asked.
            property bool byMouse: false
            readonly property bool visualFocus: activeFocus && !byMouse

            objectName: "heading"
            Layout.fillWidth: true
            implicitHeight: question.implicitHeight
            Accessible.role: Accessible.Heading
            Accessible.name: page.stop.title
            Accessible.description: page.stop.body
            Accessible.focusable: true

            // Tab doesn't stop here, and Qt would go on from the start of the window instead of from this place.
            Keys.onTabPressed: heading.nextItemInFocusChain(true).forceActiveFocus(Qt.TabFocusReason)
            Keys.onBacktabPressed: heading.nextItemInFocusChain(false).forceActiveFocus(Qt.BacktabFocusReason)

            FocusRing {
                objectName: "headingRing"
                target: heading
            }

            RowLayout {
                id: question

                width: parent.width
                spacing: Theme.space4

                StatusCircle {
                    Layout.alignment: Qt.AlignTop
                    iconName: "shield-exclamation-point"
                    busy: page.stop.loading
                    tone: page.stop.answered ? Theme.Accent : Theme.Warning
                }

                ColumnLayout {
                    Layout.fillWidth: true
                    spacing: Theme.space2

                    Label {
                        objectName: "stopTitle"
                        Layout.fillWidth: true
                        words: page.stop.title
                        textStyle: Theme.Title
                        wrapMode: Text.Wrap
                        Accessible.ignored: true
                    }

                    Label {
                        objectName: "stopBody"
                        Layout.fillWidth: true
                        Layout.maximumWidth: Theme.scaled(Theme.paragraphWidth)
                        visible: text !== ""
                        words: page.stop.body
                        color: Theme.textSoft
                        wrapMode: Text.Wrap
                        Accessible.ignored: true
                    }
                }
            }
        }

        ActionButton {
            objectName: "check"
            Layout.alignment: Qt.AlignLeft
            // Where no answer is the recommended one, looking again is.
            variant: page.recommends ? Button.Secondary : Button.Primary
            enabled: !page.stop.held
            spec: page.stop.check
            onRequested: action => page.accounts.act(action)
        }

        GridLayout {
            Layout.fillWidth: true
            visible: page.stop.cards.length > 0
            columns: page.compact || page.stop.cards.length < 2 ? 1 : 2
            uniformCellWidths: true
            columnSpacing: Theme.space4
            rowSpacing: Theme.space4

            Repeater {
                // The cards stay while what is asked changes.
                model: 2

                Card {
                    id: card

                    required property int index
                    readonly property var choice: page.stop.cards[index] ?? null
                    readonly property bool recommended: choice?.recommended ?? false

                    objectName: "card" + index
                    Layout.fillWidth: true
                    Layout.fillHeight: true
                    visible: choice !== null
                    color: recommended ? Theme.successTint : Theme.surface
                    border.color: recommended ? Theme.successLine : Theme.line
                    Accessible.role: Accessible.Grouping
                    Accessible.name: choice?.title ?? ""
                    Accessible.description: recommended ? "Recommended" : ""

                    Label {
                        objectName: "cardTitle"
                        Layout.fillWidth: true
                        words: card.choice?.title ?? ""
                        textStyle: Theme.Heading
                        wrapMode: Text.Wrap
                    }

                    Label {
                        objectName: "cardText"
                        Layout.fillWidth: true
                        words: card.choice?.text ?? ""
                        textStyle: Theme.Small
                        color: Theme.textSoft
                        wrapMode: Text.Wrap
                    }

                    // Beside a taller card the buttons stand on one line.
                    Item {
                        Layout.fillHeight: true
                    }

                    ActionButton {
                        objectName: "answer"
                        Layout.alignment: Qt.AlignLeft
                        Layout.maximumWidth: parent.width
                        variant: card.recommended ? Button.Primary : Button.Secondary
                        keysHeld: page.keysHeld || page.guarded
                        // The one that was chosen stays, busy, with the focus.
                        enabled: !page.stop.held || busy
                        spec: card.choice?.button ?? null
                        Accessible.description: busy ? "Working" : (card.choice?.text ?? "")
                        // Nothing is asked any more: the keyboard goes to what the page says instead.
                        onWantedChanged: {
                            if (!wanted && activeFocus)
                                heading.forceActiveFocus(Qt.OtherFocusReason)
                        }
                        onRequested: page.answer(card.choice.choice)
                    }
                }
            }
        }

        Rectangle {
            objectName: "filesCard"
            Layout.fillWidth: true
            implicitHeight: files.implicitHeight + 2 * Theme.lineWidth
            visible: page.stop.files.length > 0
            radius: Theme.radiusCard
            color: Theme.surface
            border.color: Theme.line
            border.width: Theme.lineWidth
            Accessible.role: Accessible.List
            Accessible.name: page.stop.filesTitle

            ColumnLayout {
                id: files

                anchors.fill: parent
                anchors.margins: Theme.lineWidth
                spacing: 0

                Rectangle {
                    Layout.fillWidth: true
                    implicitHeight: band.implicitHeight + 2 * Theme.space1
                    topLeftRadius: Theme.radiusCard - Theme.lineWidth
                    topRightRadius: topLeftRadius
                    color: Theme.subtle

                    RowLayout {
                        id: band

                        anchors.left: parent.left
                        anchors.right: parent.right
                        anchors.verticalCenter: parent.verticalCenter
                        anchors.leftMargin: Theme.space4
                        anchors.rightMargin: Theme.space4
                        spacing: Theme.space3

                        Label {
                            objectName: "filesTitle"
                            Layout.fillWidth: true
                            text: page.stop.filesTitle
                            textStyle: Theme.Small
                            strong: true
                            wrapMode: Text.Wrap
                            Accessible.role: Accessible.Heading
                        }

                        LinkButton {
                            objectName: "reviewAll"
                            visible: text !== ""
                            text: page.stop.all.text
                            onClicked: page.accounts.act(page.stop.all.action)
                        }
                    }
                }

                Repeater {
                    model: page.stop.files

                    Item {
                        id: file

                        required property int index
                        required property var modelData

                        objectName: "stopFile" + index
                        Layout.fillWidth: true
                        implicitHeight: Math.max(Theme.rowHeightCompact,
                                                 line.implicitHeight + 2 * Theme.space1)
                        Accessible.role: Accessible.ListItem
                        Accessible.name: modelData.spoken

                        Rectangle {
                            width: parent.width
                            height: Theme.lineWidth
                            color: Theme.divider
                        }

                        RowLayout {
                            id: line

                            anchors.left: parent.left
                            anchors.right: parent.right
                            anchors.verticalCenter: parent.verticalCenter
                            anchors.leftMargin: Theme.space4
                            anchors.rightMargin: Theme.space4
                            spacing: Theme.space3

                            ColumnLayout {
                                Layout.fillWidth: true
                                spacing: 0

                                Label {
                                    objectName: "fileName"
                                    Layout.fillWidth: true
                                    text: file.modelData.title
                                    textStyle: Theme.Small
                                    elide: Text.ElideMiddle
                                    Accessible.ignored: true
                                }

                                Label {
                                    Layout.fillWidth: true
                                    visible: page.compact
                                    text: file.modelData.action
                                    textStyle: Theme.Caption
                                    color: Theme.muted
                                    elide: Text.ElideMiddle
                                    Accessible.ignored: true
                                }
                            }

                            Label {
                                Layout.preferredWidth: Theme.scaled(Theme.columnFolder)
                                visible: !page.compact
                                text: file.modelData.action
                                textStyle: Theme.Small
                                color: Theme.muted
                                elide: Text.ElideMiddle
                                Accessible.ignored: true
                            }

                            Label {
                                Layout.preferredWidth: Theme.scaled(Theme.columnSize)
                                text: file.modelData.figure
                                textStyle: Theme.Small
                                tabular: true
                                color: Theme.muted
                                horizontalAlignment: Text.AlignRight
                                Accessible.ignored: true
                            }
                        }
                    }
                }
            }
        }

        Label {
            objectName: "foot"
            Layout.fillWidth: true
            visible: text !== ""
            words: page.stop.foot
            textStyle: Theme.Caption
            color: Theme.muted
            wrapMode: Text.Wrap
        }
    }
}
