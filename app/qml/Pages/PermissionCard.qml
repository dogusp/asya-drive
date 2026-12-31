// What is missing to look for sites, and who can do something about it (DESIGN §22.4). It stands where the sites
// would, and is no trouble of the account.
import QtQuick
import QtQuick.Layouts
import io.github.dogusp.AsyaDrive

Card {
    id: card

    required property QtObject accounts
    // `PermissionView` in app/src/accounts/libraries.rs.
    required property var permission
    // Whether it is there at all: `visible` is false for every child of a hidden parent.
    readonly property bool wanted: (permission?.title ?? "") !== ""
    // Its first control, if it has one.
    readonly property Item first: [other, primary].find(button => button.wanted) ?? null

    visible: wanted
    Accessible.role: Accessible.Grouping
    Accessible.name: permission?.title ?? ""

    Label {
        objectName: "permissionTitle"
        Layout.fillWidth: true
        words: card.permission?.title ?? ""
        textStyle: Theme.Heading
        wrapMode: Text.Wrap
        Accessible.role: Accessible.Heading
    }

    Label {
        objectName: "permissionText"
        Layout.fillWidth: true
        words: card.permission?.text ?? ""
        textStyle: Theme.Small
        color: Theme.textSoft
        wrapMode: Text.Wrap
    }

    // Each is named by what it does, wherever it stands.
    function nameOf(spec) {
        switch (spec?.action ?? "") {
        case "allowSites": return "sitesAllow"
        case "copySitesRequest": return "sitesRequest"
        case "checkSitesAgain": return "sitesCheckAgain"
        case "copySitesDetails": return "sitesDetails"
        default: return ""
        }
    }

    Flow {
        Layout.fillWidth: true
        visible: other.wanted || primary.wanted
        spacing: Theme.space2

        ActionButton {
            id: other

            objectName: card.nameOf(spec)
            spec: card.permission?.other ?? null
            onRequested: action => card.accounts.act(action)
        }

        ActionButton {
            id: primary

            objectName: card.nameOf(spec)
            variant: Button.Primary
            spec: card.permission?.primary ?? null
            onRequested: action => card.accounts.act(action)
        }
    }

    DetailsSection {
        Layout.fillWidth: true
        accounts: card.accounts
        details: card.permission?.details ?? ""
    }
}
