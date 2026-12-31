// "Shared library", in the place of Storage on a library's page (DESIGN §22.6): who else is concerned, or that
// files are only read here (§22.8).
import QtQuick
import QtQuick.Layouts
import io.github.dogusp.AsyaDrive

Card {
    id: card

    // `SharedView` in app/src/accounts/libraries.rs; null on an account's page.
    required property var shared
    // Whether it is there at all: `visible` is false for every child of a hidden parent.
    readonly property bool wanted: (shared?.title ?? "") !== ""

    signal requested(string action)

    visible: wanted
    Accessible.role: Accessible.Grouping
    Accessible.name: "Shared library"

    Label {
        text: "Shared library"
        textStyle: Theme.Caption
        strong: true
        color: Theme.muted
        // The group says it.
        Accessible.ignored: true
    }

    Label {
        objectName: "sharedTitle"
        Layout.fillWidth: true
        words: card.shared?.title ?? ""
        strong: true
        wrapMode: Text.Wrap
    }

    Label {
        objectName: "sharedText"
        Layout.fillWidth: true
        words: card.shared?.text ?? ""
        textStyle: Theme.Small
        color: Theme.muted
        wrapMode: Text.Wrap
    }

    Flow {
        Layout.fillWidth: true
        spacing: Theme.space4

        LinkButton {
            objectName: "openSite"
            width: Math.min(implicitWidth, parent.width)
            visible: text !== ""
            text: card.shared?.open?.text ?? ""
            address: card.shared?.address ?? ""
            onClicked: card.requested(card.shared.open.action)
        }

        LinkButton {
            objectName: "whyReadOnly"
            visible: text !== ""
            text: card.shared?.why?.text ?? ""
            Accessible.name: "Why files are only read here"
            onClicked: card.requested(card.shared.why.action)
        }
    }

    // Beside a taller card its lines stay at the top.
    Item {
        Layout.fillHeight: true
    }
}
