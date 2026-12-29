// Making a client that works for several accounts or an organisation (DESIGN §18.3), step by step.
import QtQuick
import QtQuick.Layouts
import io.github.dogusp.AsyaDrive

ColumnLayout {
    id: list

    required property QtObject accounts

    // The names of the buttons are written as Google writes them.
    readonly property var steps: [
        { heading: "Make a project", page: "NewProject",
          words: "Give it a name and select Create. It can take a few minutes." },
        { heading: "Switch on the Google Drive API", page: "EnableApi",
          words: "Select Enable in that project." },
        { heading: "Describe the app", page: "Branding",
          words: "Any name, such as \"Asya Drive\", and your address. Choose \"External\" as the "
                 + "audience, or \"Internal\" if only your organisation's members will use it." },
        { heading: "Choose what it may do", page: "DataAccess", scope: true,
          words: "Add the scope https://www.googleapis.com/auth/drive and save. Not needed for "
                 + "\"Internal\"." },
        { heading: "Publish it", page: "Audience",
          words: "Select Publish app. Without that every sign-in ends after 7 days. Not needed for "
                 + "\"Internal\"." },
        { heading: "Make the client", page: "Clients",
          words: "Select Create Client, choose \"Desktop app\", and download the file." }
    ]

    spacing: Theme.space3
    Accessible.role: Accessible.List
    Accessible.name: "Steps"

    Repeater {
        model: list.steps

        RowLayout {
            id: step

            required property int index
            required property var modelData

            objectName: "step" + index
            Layout.fillWidth: true
            spacing: Theme.space2
            Accessible.role: Accessible.ListItem
            Accessible.name: (index + 1) + ". " + modelData.heading

            Label {
                Layout.alignment: Qt.AlignTop
                text: (step.index + 1) + "."
                strong: true
                tabular: true
                Accessible.ignored: true
            }

            ColumnLayout {
                Layout.fillWidth: true
                spacing: 0

                Label {
                    Layout.fillWidth: true
                    text: step.modelData.heading
                    strong: true
                    wrapMode: Text.Wrap
                }

                Label {
                    objectName: "stepWords"
                    Layout.fillWidth: true
                    words: step.modelData.words
                    textStyle: Theme.Small
                    color: Theme.textSoft
                    // The scope is one long word.
                    wrapMode: Text.Wrap
                }

                Flow {
                    Layout.fillWidth: true
                    spacing: Theme.space4

                    LinkButton {
                        objectName: "openStep" + step.index
                        text: "Open"
                        Accessible.name: "Open Google's page: " + step.modelData.heading
                        onClicked: list.accounts.act("openGoogle" + step.modelData.page)
                    }

                    LinkButton {
                        objectName: "copyScope"
                        visible: step.modelData.scope ?? false
                        text: "Copy"
                        Accessible.name: "Copy the scope"
                        onClicked: list.accounts.act("copyScope")
                    }
                }
            }
        }
    }
}
