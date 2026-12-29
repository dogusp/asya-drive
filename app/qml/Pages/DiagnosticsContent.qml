// The dialog "Save diagnostics" (DESIGN §9.5): the files of the archive, each to be opened and read as
// it will be saved, and whether names go into them.
import QtQuick
import QtQuick.Layouts
import io.github.dogusp.AsyaDrive

ColumnLayout {
    id: content

    required property QtObject accounts
    // `DiagnosticsView` in app/src/accounts/view.rs.
    required property var report

    // The texts are read again only when there are others.
    readonly property int serial: report.serial

    spacing: Theme.space4

    RowLayout {
        Layout.fillWidth: true
        visible: content.report.heading !== ""
        spacing: Theme.space2

        Spinner {
            objectName: "preparing"
            size: Theme.spinnerSmall
            visible: content.report.preparing
        }

        Label {
            objectName: "diagnosticsHeading"
            Layout.fillWidth: true
            text: content.report.heading
            color: Theme.textSoft
            wrapMode: Text.Wrap
        }
    }

    ColumnLayout {
        objectName: "files"
        Layout.fillWidth: true
        // While another report is prepared this one stands here, so nothing jumps.
        enabled: !content.report.preparing
        opacity: enabled ? 1 : Theme.disabledOpacity
        visible: files.count > 0
        spacing: Theme.space1
        Accessible.role: Accessible.Grouping
        Accessible.name: "Files in the archive"

        Repeater {
            id: files

            // A number: what is open stays open when the texts change.
            model: content.report.rows.length

            ColumnLayout {
                id: file

                required property int index
                readonly property var row: content.report.rows[index] ?? null

                Layout.fillWidth: true
                spacing: Theme.space1

                RowLayout {
                    Layout.fillWidth: true
                    spacing: Theme.space2

                    Expander {
                        id: expander

                        objectName: "file" + file.index
                        text: file.row?.name ?? ""
                        opens: shown
                        Accessible.description: size.text
                    }

                    Label {
                        id: size

                        objectName: "size" + file.index
                        Layout.fillWidth: true
                        text: file.row?.size ?? ""
                        textStyle: Theme.Small
                        color: Theme.muted
                        tabular: true
                        Accessible.ignored: true
                    }
                }

                // Read from the Rust side when it is opened.
                Loader {
                    id: shown

                    Layout.fillWidth: true
                    active: expander.expanded
                    visible: active
                    sourceComponent: TextPreview {
                        objectName: "text" + file.index
                        name: file.row?.name ?? ""
                        lines: content.serial > 0
                            ? content.accounts.diagnosticsLines(file.index) : []
                    }
                }
            }
        }
    }

    CheckBox {
        objectName: "includeNames"
        Layout.fillWidth: true
        text: "Include file, folder and account names"
        description: "Adds file and folder names, account names, email addresses, the name of your "
                     + "organisation, and error messages from your drive and your system. Helps when "
                     + "one file won't sync; anyone who gets the archive can read them."
        on: content.report.names
        enabled: !content.report.held
        onTurned: on => content.accounts.includeNames(on)
    }
}
