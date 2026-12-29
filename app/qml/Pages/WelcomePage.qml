// The first run: no account yet (DESIGN §7.2).
import QtQuick
import QtQuick.Layouts
import io.github.dogusp.AsyaDrive

StatusPage {
    id: page

    required property QtObject accounts

    picture: Qt.resolvedUrl("../../resources/images/app-icon.png")
    title: "Welcome to Asya Drive"
    body: "Asya Drive keeps a folder on this computer in step with your " + accounts.services.names
          + ". It works quietly in the background. Anything Asya Drive removes goes to the trash or "
          + "the recycle bin first."

    // Gives the keyboard focus to the page's first control.
    function land(reason) {
        add.forceActiveFocus(reason)
        return true
    }

    Button {
        id: add

        objectName: "addAccount"
        Layout.alignment: Qt.AlignHCenter
        variant: Button.Primary
        text: "Add account"
        focus: true
        onClicked: page.accounts.act("addAccount")
    }
}
