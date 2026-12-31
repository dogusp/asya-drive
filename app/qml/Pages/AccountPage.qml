// An account's page (DESIGN §5.1): who it is, how it is, its folder and storage or what is on its
// way, and what was done lately. A SharePoint library's page is the same one, with the card "Shared library" in the
// place of Storage (§22.6).
import QtQuick
import QtQuick.Layouts
import io.github.dogusp.AsyaDrive

FocusScope {
    id: page

    required property QtObject accounts
    readonly property var account: accounts.account
    readonly property bool narrow: Window.width < Theme.wideLayout
    // How much of the page's bottom a toast covers.
    property real covered: 0
    property bool sidebarHidden: false
    // `SharedView` in app/src/accounts/libraries.rs: what a library's page has beside its folder.
    readonly property var shared: accounts.shared ?? null

    // The account's libraries are wanted, which are in the sidebar.
    signal librariesRequested()

    Accessible.role: Accessible.Pane
    Accessible.name: account.ready ? account.name + ": " + account.title : account.name

    // Sent with every announcement, as it is made.
    signal announced(string text)

    // What was said last, so each thing is said once: a page as it opens by its name, a status
    // that changes while it shows by its title and detail. One that comes and goes as files change
    // is not said (DESIGN §5.7), only that it took the place of something else.
    property string saidAccount
    property string saidStatus

    function announce() {
        // A page that was just taken away has no parent.
        if (!page.parent || !account.ready)
            return
        const status = account.quiet ? "" : account.title + ". " + account.detail
        if (account.id !== saidAccount)
            say(page.Accessible.name)
        else if (status !== saidStatus)
            say(status !== "" ? status : account.title)
        saidAccount = account.id
        saidStatus = status
    }

    function say(text) {
        page.Accessible.announce(text)
        page.announced(text)
    }

    onAccountChanged: Qt.callLater(page.announce)
    Component.onCompleted: Qt.callLater(page.announce)

    // Gives the keyboard focus to the page's first control: the header's primary button, else
    // the Storage card's **Try again**. False when it has neither.
    function land(reason) {
        for (const item of [primary, secondary, extra, storage.retryButton]) {
            if (item.visible) {
                item.forceActiveFocus(reason)
                return true
            }
        }
        return false
    }

    // F6: the page's first control, or its header where it has none or the account is still being
    // read, so the key always has somewhere to go.
    function enter(reason) {
        if (!land(reason))
            header.forceActiveFocus(reason)
    }

    function scrollPage(direction) {
        scroller.scrollPage(direction)
    }

    ScrollArea {
        id: scroller

        objectName: "scroller"
        anchors.fill: parent
        covered: page.covered
        spacing: Theme.space6

        Item {
            id: header

            // Reached with F6 only, never with Tab: it does nothing but say how the account is.
            readonly property bool visualFocus: activeFocus

            objectName: "header"
            Layout.fillWidth: true
            implicitHeight: headerColumn.implicitHeight
            Accessible.role: Accessible.Grouping
            Accessible.name: page.Accessible.name
            Accessible.description: page.account.detail
            Accessible.focusable: true

            FocusRing {
                objectName: "headerRing"
                target: header
            }

            ColumnLayout {
                id: headerColumn

                width: parent.width
                spacing: Theme.space3

                Item {
                    Layout.fillWidth: true
                    implicitHeight: identity.implicitHeight

                    // Selectable with the mouse, so the address can be copied; the keyboard has no
                    // stop here.
                    TextInput {
                        id: identity

                        objectName: "identity"
                        readonly property bool cut: contentWidth > width

                        width: parent.width
                        text: page.account.identity
                        readOnly: true
                        selectByMouse: true
                        activeFocusOnTab: false
                        clip: true
                        autoScroll: activeFocus
                        visible: !cutIdentity.visible
                        font: Theme.font(Theme.Caption, false, false)
                        color: Theme.muted
                        selectionColor: Theme.accent
                        selectedTextColor: Theme.textOnAccent
                        Accessible.role: Accessible.StaticText
                        Accessible.name: text
                    }

                    // Too long for the pane: elided, the whole of it as the tooltip.
                    Label {
                        id: cutIdentity

                        objectName: "cutIdentity"
                        width: parent.width
                        visible: implicitWidth > width
                        text: page.account.identity
                        textStyle: Theme.Caption
                        color: Theme.muted
                        elide: Text.ElideRight

                        HoverHandler {
                            id: identityHover
                        }

                        ToolTip {
                            text: page.account.identityTip || page.account.identity
                            visible: identityHover.hovered
                        }
                    }
                }

                GridLayout {
                    Layout.fillWidth: true
                    visible: page.account.ready
                    columns: page.narrow ? 2 : 3
                    columnSpacing: Theme.space4
                    rowSpacing: Theme.space3

                    StatusCircle {
                        Layout.alignment: Qt.AlignTop
                        iconName: page.account.icon
                        busy: page.account.spinner
                        tone: Theme.toneNamed(page.account.tone)
                    }

                    ColumnLayout {
                        Layout.fillWidth: true
                        Layout.alignment: Qt.AlignVCenter
                        spacing: Theme.space1

                        Label {
                            objectName: "statusTitle"
                            Layout.fillWidth: true
                            words: page.account.title
                            textStyle: Theme.Title
                            wrapMode: Text.Wrap
                            Accessible.role: Accessible.Heading
                        }

                        // A library's name, where the sentence under it can't begin with it (DESIGN §22.6).
                        Label {
                            objectName: "statusOver"
                            Layout.fillWidth: true
                            visible: text !== ""
                            words: page.account.over ?? ""
                            strong: true
                            wrapMode: Text.Wrap
                        }

                        Label {
                            objectName: "statusDetail"
                            Layout.fillWidth: true
                            words: page.account.detail
                            color: Theme.muted
                            wrapMode: Text.Wrap
                        }
                    }

                    Flow {
                        id: buttons

                        // Beside the text while there is room for both; under it otherwise.
                        Layout.column: page.narrow ? 1 : 2
                        Layout.row: page.narrow ? 1 : 0
                        Layout.fillWidth: page.narrow
                        Layout.preferredWidth: page.narrow ? -1 : beside
                        Layout.alignment: page.narrow ? Qt.AlignLeft : Qt.AlignVCenter
                        visible: primary.wanted || secondary.wanted || extra.wanted
                        spacing: page.narrow ? Theme.space2 : Theme.space4

                        readonly property var shown: [extra, secondary, primary]
                            .filter(button => button.wanted)
                        readonly property real both: shown.reduce(
                            (sum, button) => sum + button.implicitWidth, 0)
                            + Math.max(0, shown.length - 1) * spacing
                        // One above the other when both would take more than their share of the row,
                        // and then along the page's right edge, as the cards under them.
                        readonly property bool stacked:
                            !page.narrow && both > scroller.column.width * 0.45
                        readonly property real beside: stacked
                            ? Math.max(...shown.map(button => button.implicitWidth)) : both
                        layoutDirection: stacked ? Qt.RightToLeft : Qt.LeftToRight

                        ActionButton {
                            id: extra

                            objectName: "extra"
                            spec: page.account.extra
                            onRequested: action => page.accounts.act(action)
                        }

                        ActionButton {
                            id: secondary

                            objectName: "secondary"
                            spec: page.account.secondary
                            onRequested: action => page.accounts.act(action)
                        }

                        ActionButton {
                            id: primary

                            objectName: "primary"
                            variant: Button.Primary
                            spec: page.account.primary
                            onRequested: action => page.accounts.act(action)
                        }
                    }

                    // What to install, where the files can't be shown without it.
                    CommandBox {
                        objectName: "stateCommand"
                        Layout.column: 1
                        Layout.row: page.narrow ? 2 : 1
                        Layout.columnSpan: page.narrow ? 1 : 2
                        Layout.fillWidth: true
                        visible: command !== ""
                        command: page.account.command ?? ""
                        onCopyRequested: page.accounts.act("copyFilesCommand")
                    }

                    DetailsSection {
                        Layout.column: 1
                        Layout.row: page.narrow ? 3 : 2
                        Layout.columnSpan: page.narrow ? 1 : 2
                        Layout.fillWidth: true
                        accounts: page.accounts
                        details: page.account.details
                        report: page.account.report
                    }
                }
            }
        }

        BannerList {
            objectName: "banners"
            Layout.fillWidth: true
            account: page.account.id
            banners: page.accounts.banners
            onRequested: action => page.accounts.act(action)
            onAnnounced: text => page.announced(text)
        }

        TransfersCard {
            id: transfers

            objectName: "transfers"
            Layout.fillWidth: true
            visible: shown > 0
            transfers: page.accounts.transfers
            onStopRequested: fetch => page.accounts.stopFetch(fetch)
            onDeparted: reason => page.enter(reason)
        }

        // The Folder card and the Storage card, side by side where there is room.
        GridLayout {
            id: cards

            readonly property bool both: folderCard.visible && (storageCard.visible || sharedCard.visible)

            Layout.fillWidth: true
            visible: transfers.shown === 0 && (page.accounts.folder.path !== ""
                                               || page.accounts.storage.figure !== "" || sharedCard.wanted)
            columns: both && !page.narrow ? 2 : 1
            uniformCellWidths: true
            columnSpacing: Theme.space4
            rowSpacing: Theme.space4

            Card {
                id: folderCard

                objectName: "folderCard"
                Layout.fillWidth: true
                Layout.fillHeight: true
                visible: page.accounts.folder.path !== ""
                Accessible.role: Accessible.Grouping
                Accessible.name: "Folder"

                Label {
                    text: "Folder"
                    textStyle: Theme.Caption
                    strong: true
                    color: Theme.muted
                    // The group says it.
                    Accessible.ignored: true
                }

                Label {
                    id: folderPath

                    objectName: "folderPath"
                    Layout.fillWidth: true
                    text: page.accounts.folder.path
                    textStyle: Theme.Heading
                    strong: true
                    elide: Text.ElideMiddle

                    HoverHandler {
                        id: folderHover
                    }

                    ToolTip {
                        text: page.accounts.folder.path
                        visible: folderPath.truncated && folderHover.hovered
                    }
                }

                Label {
                    objectName: "folderLine"
                    Layout.fillWidth: true
                    visible: text !== ""
                    text: page.accounts.folder.line
                    textStyle: Theme.Small
                    tabular: true
                    color: Theme.muted
                    wrapMode: Text.Wrap
                }

                // How much of the files is here, where they download when they are opened (DESIGN §20.5).
                Flow {
                    Layout.fillWidth: true
                    visible: filesLine.text !== ""
                    spacing: Theme.space2

                    Label {
                        id: filesLine

                        objectName: "filesLine"
                        width: Math.min(implicitWidth, parent.width)
                        height: Math.max(implicitHeight, Theme.pointerTarget)
                        text: page.accounts.folder.here ?? ""
                        textStyle: Theme.Small
                        tabular: true
                        color: Theme.muted
                        wrapMode: Text.Wrap
                    }

                    LinkButton {
                        objectName: "manageFiles"
                        width: Math.min(implicitWidth, parent.width)
                        visible: text !== ""
                        text: page.accounts.folder.manage?.text ?? ""
                        Accessible.name: "Manage files on this computer"
                        onClicked: page.accounts.act(page.accounts.folder.manage.action)
                    }
                }

                Label {
                    objectName: "folderNote"
                    Layout.fillWidth: true
                    visible: text !== ""
                    text: page.accounts.folder.note
                    textStyle: Theme.Caption
                    color: Theme.muted
                    wrapMode: Text.Wrap
                }

                Label {
                    objectName: "folderLeaving"
                    Layout.fillWidth: true
                    visible: text !== ""
                    words: page.accounts.folder.leaving
                    textStyle: Theme.Caption
                    color: Theme.muted
                    wrapMode: Text.Wrap
                }

                ActionButton {
                    objectName: "bothWays"
                    Layout.alignment: Qt.AlignLeft
                    Layout.maximumWidth: parent.width
                    spec: page.accounts.folder.bothWays
                    onRequested: action => page.accounts.act(action)
                }

                LinkButton {
                    objectName: "folderFiles"
                    Layout.maximumWidth: parent.width
                    visible: text !== ""
                    text: page.accounts.folder.files?.text ?? ""
                    onClicked: page.accounts.act(page.accounts.folder.files.action)
                }

                LinkButton {
                    objectName: "chooseFolders"
                    Layout.maximumWidth: parent.width
                    visible: text !== ""
                    text: page.accounts.folder.choose?.text ?? ""
                    onClicked: page.accounts.act(page.accounts.folder.choose.action)
                }

                // The way to the libraries while the sidebar is hidden (DESIGN §22.2).
                Flow {
                    objectName: "librariesLine"
                    Layout.fillWidth: true
                    visible: page.sidebarHidden && librariesText.text !== ""
                    spacing: Theme.space2

                    Label {
                        id: librariesText

                        width: Math.min(implicitWidth, parent.width)
                        height: Math.max(implicitHeight, Theme.pointerTarget)
                        text: page.accounts.folder.libraries ?? ""
                        textStyle: Theme.Small
                        color: Theme.muted
                        wrapMode: Text.Wrap
                    }

                    LinkButton {
                        objectName: "showLibraries"
                        text: "Show"
                        Accessible.name: "Show the libraries in the sidebar"
                        onClicked: page.librariesRequested()
                    }
                }

                // Beside a taller card its lines stay at the top.
                Item {
                    Layout.fillHeight: true
                }
            }

            Card {
                id: storageCard

                Layout.fillWidth: true
                Layout.fillHeight: true
                visible: page.accounts.storage.figure !== ""

                Label {
                    text: "Storage"
                    textStyle: Theme.Caption
                    strong: true
                    color: Theme.muted
                    // The group below says it.
                    Accessible.ignored: true
                }

                StorageContent {
                    id: storage

                    Layout.fillWidth: true
                    account: page.account.id
                    storage: page.accounts.storage
                    onRequested: action => page.accounts.act(action)
                    onAnnounced: text => page.announced(text)
                }

                Item {
                    Layout.fillHeight: true
                }
            }

            SharedCard {
                id: sharedCard

                objectName: "sharedCard"
                Layout.fillWidth: true
                Layout.fillHeight: true
                shared: page.shared
                onRequested: action => page.accounts.act(action)
            }
        }

        ActivityList {
            objectName: "activity"
            Layout.fillWidth: true
            visible: page.accounts.activity.shows
            activity: page.accounts.activity
            onChosen: entry => page.accounts.showFile(page.account.id, entry)
            onAllRequested: page.accounts.act("showActivity")
        }
    }
}
