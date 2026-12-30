// Settings › About (DESIGN §9.5, §15.6).
import QtQuick
import QtQuick.Layouts
import io.github.dogusp.AsyaDrive

ScrollArea {
    id: tab

    required property QtObject accounts

    objectName: "about"
    paddingTop: Theme.space5
    spacing: Theme.space5

    ColumnLayout {
        Layout.fillWidth: true
        spacing: Theme.space1

        Label {
            objectName: "version"
            Layout.fillWidth: true
            words: "Asya Drive " + tab.accounts.version
            textStyle: Theme.Heading
            wrapMode: Text.Wrap
        }

        Label {
            objectName: "installed"
            Layout.fillWidth: true
            visible: text !== ""
            words: tab.accounts.installed
            textStyle: Theme.Caption
            color: Theme.muted
            wrapMode: Text.Wrap
        }

        Label {
            objectName: "service"
            Layout.fillWidth: true
            visible: text !== ""
            words: tab.accounts.service
            textStyle: Theme.Caption
            color: Theme.muted
            wrapMode: Text.Wrap
        }
    }

    NewVersionCard {
        Layout.fillWidth: true
        accounts: tab.accounts
    }

    Label {
        Layout.fillWidth: true
        text: "Free software under the GNU GPL, version 3 or later. No ads, no tracking, no "
              + "server of ours."
        color: Theme.textSoft
        wrapMode: Text.Wrap
    }

    Label {
        objectName: "trademarks"
        Layout.fillWidth: true
        visible: tab.accounts?.services?.several ?? false
        words: "Google Drive is a trademark of Google LLC. Microsoft and OneDrive are trademarks of "
               + "the Microsoft group of companies. Asya Drive is not made or endorsed by either."
        textStyle: Theme.Caption
        color: Theme.muted
        wrapMode: Text.Wrap
    }

    RowLayout {
        spacing: Theme.space5

        LinkButton {
            objectName: "sourceCode"
            text: "Source code"
            address: tab.accounts.sourceAddress
            onClicked: tab.accounts.act("openSource")
        }

        LinkButton {
            objectName: "reportProblem"
            text: "Report a problem"
            address: tab.accounts.issuesAddress
            onClicked: tab.accounts.act("reportProblem")
        }
    }

    ColumnLayout {
        Layout.fillWidth: true
        spacing: Theme.space2

        Label {
            Layout.fillWidth: true
            text: "Diagnostics"
            textStyle: Theme.Heading
            Accessible.role: Accessible.Heading
        }

        Card {
            Layout.fillWidth: true

            SettingRow {
                id: diagnosticsRow

                accounts: tab.accounts
                label: "Save diagnostics"
                description: "An archive to attach to a problem report. You see what's in it before "
                             + "it's saved; Asya Drive never sends anything."

                Button {
                    objectName: "saveDiagnostics"
                    text: "Save diagnostics…"
                    description: diagnosticsRow.spoken
                    onClicked: tab.accounts.act("saveDiagnostics")
                }
            }
        }
    }
}
