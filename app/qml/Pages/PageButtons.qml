// **Open Google's page** and **Copy address** for one of Google's pages (DESIGN §18.3).
import QtQuick
import io.github.dogusp.AsyaDrive

Flow {
    id: buttons

    required property QtObject accounts
    // The page, as the actions of the Rust side end: "NewClient", "EnableApi".
    required property string page
    // What the page is for, for a screen reader: there are two of these on a page.
    required property string purpose
    readonly property alias openButton: open

    spacing: Theme.space2

    Button {
        id: open

        objectName: "open" + buttons.page
        text: "Open Google's page"
        description: buttons.purpose
        onClicked: buttons.accounts.act("openGoogle" + buttons.page)
    }

    Button {
        objectName: "copy" + buttons.page
        variant: Button.Quiet
        text: "Copy address"
        description: buttons.purpose
        onClicked: buttons.accounts.act("copyGoogle" + buttons.page)
    }
}
