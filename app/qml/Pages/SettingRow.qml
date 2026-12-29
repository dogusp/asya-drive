// A row of Settings (DESIGN §9.1): what the setting is on the left, its control on the right, and
// under them the line that says what stands in its way or what is not known.
import QtQuick
import QtQuick.Layouts
import io.github.dogusp.AsyaDrive

ColumnLayout {
    id: row

    required property QtObject accounts
    required property string label
    property string description
    // The line; empty for none.
    property string line
    property bool warning: false
    // For **Show details**; empty for none.
    property string details
    // **Try again**, as the Rust side describes it.
    property var retry: null
    // What a screen reader says of the control besides its name.
    readonly property string spoken: [description, line].filter(text => text !== "").join(" ")
    // The control.
    default property alias content: holder.data

    // The words were clicked: they belong to the control.
    signal wordsClicked()

    Layout.fillWidth: true
    Layout.minimumHeight: Theme.scaled(Theme.settingsRowMin) - 2 * Theme.space2
    Layout.topMargin: Theme.space2
    Layout.bottomMargin: Theme.space2
    spacing: Theme.space2
    Accessible.role: Accessible.Grouping
    Accessible.name: label

    // The answer of the desktop, or a failure, comes while the focus is on the control. What was
    // there as the page opened is not news.
    property bool opened: false

    Component.onCompleted: opened = true
    onLineChanged: {
        if (opened && line !== "")
            Accessible.announce(line)
    }

    RowLayout {
        Layout.fillWidth: true
        spacing: Theme.space5

        ColumnLayout {
            Layout.fillWidth: true
            Layout.alignment: Qt.AlignVCenter
            spacing: 0

            Label {
                Layout.fillWidth: true
                words: row.label
                strong: true
                wrapMode: Text.Wrap
                Accessible.ignored: true
            }

            Label {
                Layout.fillWidth: true
                visible: text !== ""
                words: row.description
                textStyle: Theme.Caption
                color: Theme.muted
                wrapMode: Text.Wrap
                Accessible.ignored: true
            }

            TapHandler {
                onTapped: row.wordsClicked()
            }
        }

        Item {
            id: holder

            Layout.alignment: Qt.AlignVCenter
            implicitWidth: childrenRect.width
            implicitHeight: childrenRect.height
        }
    }

    RowLayout {
        Layout.fillWidth: true
        visible: row.line !== ""
        spacing: Theme.space2

        Icon {
            Layout.alignment: Qt.AlignTop
            visible: row.warning
            name: "triangle-exclamation-point"
            color: Theme.warning
        }

        Label {
            objectName: "line"
            Layout.fillWidth: true
            words: row.line
            textStyle: Theme.Caption
            color: row.warning ? Theme.text : Theme.muted
            wrapMode: Text.Wrap
        }
    }

    ActionButton {
        objectName: "retry"
        Layout.alignment: Qt.AlignLeft
        spec: row.retry
        onRequested: action => row.accounts.act(action)
    }

    DetailsSection {
        Layout.fillWidth: true
        accounts: row.accounts
        details: row.details
    }
}
