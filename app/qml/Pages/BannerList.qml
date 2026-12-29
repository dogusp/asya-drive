// The banners of an account's page (DESIGN §5.3): the first two, and what there was no room for as
// links under them.
import QtQuick
import QtQuick.Layouts
import io.github.dogusp.AsyaDrive

ColumnLayout {
    id: list

    // `BannersView` in app/src/accounts/view.rs.
    required property var banners
    // Whose they are: another account's are not news.
    required property string account
    // The banners and links there can be. They stay while what they say changes, so the keyboard
    // focus does.
    readonly property int most: 2
    readonly property int mostLinks: 6

    signal requested(string action)
    // Sent with every announcement, as it is made.
    signal announced(string text)

    spacing: Theme.space3
    visible: banners.rows.length > 0

    // What each is about; its words change with every file.
    readonly property var about: banners.rows.map(row => row.icon + " " + row.button.action)
    property var known: []
    property string knownFor

    onAboutChanged: Qt.callLater(list.announce)
    Component.onCompleted: Qt.callLater(list.announce)

    function announce() {
        // A page that was just taken away has no parent.
        if (!list.parent)
            return
        const fresh = knownFor === account
            ? banners.rows.filter((row, index) => !known.includes(about[index])) : []
        known = about
        knownFor = account
        if (fresh.length === 0)
            return
        const text = fresh.map(row => row.text).join(" ")
        list.Accessible.announce(text)
        list.announced(text)
    }

    Repeater {
        model: list.most

        Banner {
            required property int index
            readonly property var row: list.banners.rows[index] ?? null

            objectName: "banner" + index
            Layout.fillWidth: true
            visible: row !== null
            tone: Theme.toneNamed(row?.tone ?? "")
            iconName: row?.icon ?? ""
            words: row?.text ?? ""
            command: row?.command ?? ""
            spec: row?.button ?? null
            first: row?.first ?? null
            onRequested: action => list.requested(action)
            onCopyRequested: list.requested("copyTrashCommand")
        }
    }

    Flow {
        id: also

        Layout.fillWidth: true
        visible: list.banners.also.length > 0
        spacing: Theme.space3

        Label {
            height: Theme.pointerTarget
            text: "Also:"
            textStyle: Theme.Small
            color: Theme.muted
        }

        Repeater {
            model: list.mostLinks

            LinkButton {
                required property int index
                readonly property var link: list.banners.also[index] ?? null

                objectName: "also" + index
                width: Math.min(implicitWidth, also.width)
                visible: link !== null
                text: link?.text ?? ""
                onClicked: list.requested(link.action)
            }
        }
    }
}
