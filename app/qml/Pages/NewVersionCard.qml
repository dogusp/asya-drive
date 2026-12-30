// Settings › About › "A new version" (DESIGN §21.2): what this version is, one button that asks GitHub, and
// what came of it. Which texts and buttons there are is decided in app/src/accounts/new_version.rs.
import QtQuick
import QtQuick.Layouts
import io.github.dogusp.AsyaDrive

Card {
    id: card

    required property QtObject accounts
    // `NewVersionView` in app/src/accounts/view.rs.
    readonly property var version: accounts.newVersion
    readonly property bool newer: version.newer ?? false
    readonly property int tone: Theme.toneNamed(version.tone ?? "")
    // A newer version has more to say, and without room beside the texts the buttons stand under them.
    readonly property bool compact: newer || width < Theme.scaled(Theme.flowWidth)

    // Sent with every announcement, as it is made.
    signal announced(string text)

    objectName: "newVersion"
    visible: version.shown ?? false
    color: newer ? Theme.toneTint(tone) : Theme.surface
    border.color: newer ? Theme.toneLine(tone) : Theme.line
    Accessible.role: Accessible.Grouping
    Accessible.name: "A new version"

    // What was there as the tab opened is not news.
    property bool opened: false
    readonly property int serial: version.serial ?? 0
    readonly property int answers: version.answers ?? 0

    Component.onCompleted: opened = true
    onSerialChanged: {
        if (!opened)
            return
        const text = version.spoken
        card.Accessible.announce(text)
        card.announced(text)
    }
    // The first button has the focus after a check, if the focus waited here. The buttons take their new
    // words first.
    onAnswersChanged: {
        const held = [openButton, checkButton].find(button => button.activeFocus)
        if (opened && held)
            Qt.callLater(card.land, held.focusReason)
    }

    function land(reason) {
        const first = [openButton, checkButton].find(button => button.wanted)
        if (first && card.visible)
            first.forceActiveFocus(reason)
    }

    // For a moment after a button became another one no press on the card counts: it was meant for the one
    // before. A check can end at any time, and one click must never be two answers.
    property int settling: Theme.keyGuard
    readonly property string offers: (version.open?.action ?? "") + " " + (version.check?.action ?? "")

    onOffersChanged: if (opened) guard.restart()

    Timer {
        id: guard

        interval: card.settling
    }

    // A button of the card. It asks for what it said as it was pressed, whatever it says at the release.
    component Choice: ActionButton {
        id: choice

        // A pointer or Space holds it, or let go of it just now. Enter and a screen reader only click.
        property bool begun: false
        property string meant

        onPressedChanged: {
            if (pressed) {
                begun = true
                meant = guard.running ? "" : (spec?.action ?? "")
            } else {
                Qt.callLater(choice.finish)
            }
        }
        onRequested: action => {
            const asked = begun ? meant : (guard.running ? "" : action)
            if (asked !== "")
                card.accounts.act(asked)
        }

        // After `clicked`, which follows the release.
        function finish() {
            if (!pressed)
                begun = false
        }
    }

    GridLayout {
        Layout.fillWidth: true
        Layout.minimumHeight: Theme.scaled(Theme.settingsRowMin) - 2 * Theme.space2
        columns: 2
        columnSpacing: Theme.space3
        rowSpacing: Theme.space3

        RowLayout {
            Layout.row: 0
            Layout.column: 0
            Layout.columnSpan: card.compact ? 2 : 1
            Layout.fillWidth: true
            Layout.alignment: Qt.AlignVCenter
            spacing: Theme.space3

            Icon {
                objectName: "newVersionIcon"
                Layout.alignment: card.newer ? Qt.AlignTop : Qt.AlignVCenter
                visible: name !== ""
                name: card.version.icon ?? ""
                size: Theme.icon
                color: Theme.toneColour(card.tone)
            }

            ColumnLayout {
                Layout.fillWidth: true
                Layout.alignment: Qt.AlignVCenter
                spacing: card.newer ? Theme.space1 : 0

                Label {
                    objectName: "newVersionTitle"
                    Layout.fillWidth: true
                    words: card.version.title ?? ""
                    strong: true
                    wrapMode: Text.Wrap
                }

                Label {
                    objectName: "newVersionLine"
                    Layout.fillWidth: true
                    words: card.version.line ?? ""
                    textStyle: card.newer ? Theme.Small : Theme.Caption
                    color: card.newer ? Theme.text : Theme.muted
                    wrapMode: Text.Wrap
                }
            }
        }

        CommandBox {
            objectName: "newVersionCommand"
            Layout.row: 1
            Layout.column: 0
            Layout.columnSpan: 2
            Layout.fillWidth: true
            visible: command !== ""
            command: card.version.command ?? ""
            onCopyRequested: card.accounts.act("copyUpdateCommand")
        }

        // Large words wrap, one button under the other.
        Flow {
            // Both beside each other; a pixel more, as the layout rounds.
            readonly property real wide: (openButton.wanted ? openButton.implicitWidth : 0)
                + (checkButton.wanted ? checkButton.implicitWidth : 0)
                + (openButton.wanted && checkButton.wanted ? spacing : 0)

            Layout.row: card.compact ? 2 : 0
            Layout.column: card.compact ? 0 : 1
            Layout.columnSpan: card.compact ? 2 : 1
            Layout.fillWidth: card.compact
            Layout.preferredWidth: Math.ceil(wide) + 1
            Layout.alignment: Qt.AlignVCenter
            spacing: Theme.space2

            Choice {
                id: openButton

                objectName: "openVersion"
                variant: card.newer ? Button.Primary : Button.Secondary
                spec: card.version.open ?? null
            }

            // One button for both, so that the focus stays on it.
            Choice {
                id: checkButton

                objectName: card.version.check?.action === "cancelVersion" ? "cancelVersion"
                                                                           : "checkVersion"
                variant: card.version.urgent ?? false ? Button.Primary : Button.Secondary
                spec: card.version.check ?? null
            }
        }
    }

    DetailsSection {
        Layout.fillWidth: true
        accounts: card.accounts
        details: card.version.details ?? ""
    }
}
