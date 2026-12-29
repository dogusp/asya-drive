// One line of what was found or what stands in the way (`Line` in app/src/accounts/view.rs): a
// spinner, an icon or a banner, and the words.
import QtQuick
import QtQuick.Layouts
import io.github.dogusp.AsyaDrive

Rectangle {
    id: sheet

    // `{look, text}`.
    required property var what
    property int textStyle: Theme.Body
    readonly property bool banner: what.look === "warning"

    Layout.fillWidth: true
    implicitHeight: row.implicitHeight + (banner ? 2 * Theme.space3 : 0)
    visible: what.text !== ""
    radius: Theme.radiusCard
    color: banner ? Theme.warningTint : Theme.none
    border.color: banner ? Theme.warningLine : Theme.none
    border.width: banner ? Theme.lineWidth : 0

    RowLayout {
        id: row

        anchors.fill: parent
        anchors.margins: sheet.banner ? Theme.space3 : 0
        spacing: Theme.space2

        Spinner {
            Layout.alignment: Qt.AlignTop
            size: Theme.spinnerSmall
            visible: sheet.what.look === "checking"
        }

        Icon {
            Layout.alignment: Qt.AlignTop
            visible: name !== ""
            name: {
                switch (sheet.what.look) {
                case "good": return "cloud-check"
                case "warning": return "triangle-exclamation-point"
                case "error": return "circle-exclamation-point"
                default: return ""
                }
            }
            color: {
                switch (sheet.what.look) {
                case "good": return Theme.success
                case "warning": return Theme.warning
                default: return Theme.danger
                }
            }
        }

        Label {
            objectName: "words"
            Layout.fillWidth: true
            words: sheet.what.text
            textStyle: sheet.textStyle
            color: {
                switch (sheet.what.look) {
                case "good":
                case "warning": return Theme.text
                case "error": return Theme.danger
                default: return Theme.muted
                }
            }
            wrapMode: Text.Wrap
        }
    }
}
