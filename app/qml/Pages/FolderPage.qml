// Where the files go (DESIGN §7.4): the step before the folders in adding an account, and what an account whose
// setup was not finished goes on with. The daemon looks at the folder; this shows what it found.
import QtQuick
import QtQuick.Layouts
import io.github.dogusp.AsyaDrive

FocusScope {
    id: page

    required property QtObject accounts
    // `FolderView` in app/src/accounts/view.rs.
    readonly property var setup: accounts.setup
    // How much of the page a toast covers, above the bar at the bottom.
    property real covered: 0
    readonly property alias bottomBar: bar
    readonly property string title: setup.title

    Accessible.role: Accessible.Pane
    Accessible.name: setup.step !== "" ? setup.step + ": " + title : title

    // Sent with every announcement, as it is made.
    signal announced(string text)

    function say(text) {
        page.Accessible.announce(text)
        page.announced(text)
    }

    // The page as it opens, with the account it is for; then what was found of each folder, but
    // not that one is being looked at.
    readonly property string found: setup.result.look === "checking" ? ""
        : [setup.trouble.text, setup.result.text, setup.space.text].filter(part => part).join(" ")
    property string said

    // How files are to be kept can be chosen; a service of before has no such choice.
    readonly property bool chooses: setup.files?.shows ?? false
    // The system chooses the folder.
    readonly property string systemFolder: setup.files?.systemFolder ?? ""
    // What is said: also why files can't download when they are opened.
    readonly property string heard: [found, chooses && !setup.files.whenOpened.enabled
                                     ? setup.files.whenOpened.text : ""].filter(part => part).join(" ")

    onHeardChanged: Qt.callLater(page.announce)
    Component.onCompleted: {
        takePath()
        Qt.callLater(page.open)
    }

    function open() {
        if (page.parent)
            page.say([page.Accessible.name, setup.library, setup.who].filter(part => part).join(". "))
    }

    function announce() {
        if (!page.parent || heard === "" || heard === said)
            return
        said = heard
        page.say(heard)
    }

    // The path the Rust side gives, once each: what the user types after it stays theirs.
    property int pathTaken: 0
    onSetupChanged: takePath()

    function takePath() {
        if (setup.pathSerial === pathTaken)
            return
        pathTaken = setup.pathSerial
        field.text = setup.path
    }

    // Gives the keyboard focus to the folder field, or to what can be pressed while it waits.
    function land(reason) {
        // The field is not there where the system chooses the folder.
        if (systemFolder !== "" && filesLoader.item && !held) {
            filesLoader.item.land(reason)
            return true
        }
        for (const item of [field.input, start, cancel]) {
            if (item.visible && item.enabled) {
                item.forceActiveFocus(reason)
                return true
            }
        }
        return false
    }

    // The field was off while the setup was being finished, and is back.
    readonly property bool held: setup.held
    onHeldChanged: if (!held) Qt.callLater(page.landAgain)

    function landAgain() {
        if (page.parent && accounts.dialog.kind === "")
            land(Qt.OtherFocusReason)
    }

    // The field goes with the keyboard in it where the system chooses the folder: the choice takes it.
    onSystemFolderChanged: Qt.callLater(page.landIfLost)

    function landIfLost() {
        if (page.parent && accounts.dialog.kind === "" && lost())
            land(Qt.OtherFocusReason)
    }

    // The keyboard is on nothing: on the page itself, or on what it is in.
    function lost() {
        const active = page.Window.activeFocusItem
        for (let item = page; item; item = item.parent) {
            if (item === active)
                return true
        }
        return active !== null && !active.visible
    }

    function scrollPage(direction) {
        scroller.scrollPage(direction)
    }

    ScrollArea {
        id: scroller

        objectName: "scroller"
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.top: parent.top
        anchors.bottom: bar.top
        columnWidth: Theme.flowWidth
        paddingTop: Theme.flowTopOffset
        covered: page.covered

        Label {
            objectName: "step"
            Layout.fillWidth: true
            visible: text !== ""
            text: page.setup.step
            textStyle: Theme.Caption
            color: Theme.muted
        }

        // Whose files they will be, before anything syncs (DESIGN §7.4).
        RowLayout {
            Layout.fillWidth: true
            spacing: Theme.space3

            Avatar {
                visible: page.setup.library === ""
                initial: page.setup.initial
            }

            LibraryMark {
                visible: page.setup.library !== ""
            }

            ColumnLayout {
                Layout.fillWidth: true
                spacing: 0

                Label {
                    objectName: "library"
                    Layout.fillWidth: true
                    visible: text !== ""
                    text: page.setup.library
                    strong: true
                    wrapMode: Text.Wrap
                }

                Label {
                    objectName: "who"
                    Layout.fillWidth: true
                    text: page.setup.who
                    strong: page.setup.library === ""
                    textStyle: page.setup.library === "" ? Theme.Body : Theme.Caption
                    color: page.setup.library === "" ? Theme.text : Theme.muted
                    wrapMode: Text.Wrap
                }

                Label {
                    Layout.fillWidth: true
                    visible: text !== ""
                    text: page.setup.kind
                    textStyle: Theme.Caption
                    color: Theme.muted
                    wrapMode: Text.Wrap
                }
            }
        }

        // The sign-in will end, which holds nobody up (DESIGN §18.5).
        Banner {
            objectName: "folderNotice"
            Layout.fillWidth: true
            visible: words !== ""
            tone: Theme.Accent
            iconName: "log-in"
            words: page.setup.notice
        }

        Label {
            objectName: "folderTitle"
            Layout.fillWidth: true
            text: page.title
            textStyle: Theme.Title
            wrapMode: Text.Wrap
            Accessible.role: Accessible.Heading
        }

        Label {
            objectName: "folderAbout"
            Layout.fillWidth: true
            words: page.setup.about
            color: Theme.textSoft
            wrapMode: Text.Wrap
        }

        // What starting agrees to stands above the folder, where nobody has to scroll to it.
        Label {
            objectName: "folderNote"
            Layout.fillWidth: true
            words: page.setup.note
            color: Theme.textSoft
            wrapMode: Text.Wrap
        }

        ColumnLayout {
            Layout.fillWidth: true
            spacing: Theme.space2

            Label {
                text: "Folder"
                strong: true
                Accessible.ignored: true
            }

            Label {
                objectName: "systemFolder"
                Layout.fillWidth: true
                visible: text !== ""
                words: page.systemFolder
                color: Theme.textSoft
                wrapMode: Text.Wrap
            }

            GridLayout {
                Layout.fillWidth: true
                visible: page.systemFolder === ""
                // Large text on a small window leaves no room beside the button.
                columns: scroller.column.width < Theme.scaled(Theme.flowWidth) * 2 / 3 ? 1 : 2
                columnSpacing: Theme.space2
                rowSpacing: Theme.space2

                TextField {
                    id: field

                    objectName: "folder"
                    Layout.fillWidth: true
                    enabled: !page.setup.held
                    name: "Folder"
                    invalid: page.setup.result.look === "error"
                    description: page.found
                    onEdited: text => page.accounts.typeFolder(text)
                    // Enter is done with the path, no more: a held key starts nothing.
                    onAccepted: if (start.enabled) start.forceActiveFocus(Qt.TabFocusReason)
                }

                ActionButton {
                    objectName: "chooseFolder"
                    enabled: !page.setup.held
                    spec: ({ text: "Choose…", action: "chooseFolder",
                             busy: page.setup.choosing })
                    Accessible.name: "Choose a folder"
                    onRequested: action => page.accounts.act(action)
                }
            }

            FoundLine {
                objectName: "result"
                what: page.setup.result
            }

            CommandBox {
                objectName: "commandBox"
                Layout.fillWidth: true
                visible: command !== ""
                command: page.setup.command
                onCopyRequested: page.accounts.act("copyCommand")
            }

            FoundLine {
                objectName: "space"
                what: page.setup.space
            }

            FoundLine {
                objectName: "trouble"
                what: page.setup.trouble
            }

            ActionButton {
                objectName: "checkFolder"
                Layout.alignment: Qt.AlignLeft
                enabled: !page.setup.held
                spec: page.setup.retry
                onRequested: action => page.accounts.act(action)
            }

            DetailsSection {
                Layout.fillWidth: true
                accounts: page.accounts
                details: page.setup.details
                report: page.setup.trouble.text !== ""
            }
        }

        Loader {
            id: filesLoader

            objectName: "filesLoader"
            Layout.fillWidth: true
            Layout.topMargin: Theme.space5 - scroller.spacing
            active: page.chooses
            visible: active
            sourceComponent: FilesChoice {
                accounts: page.accounts
                files: page.setup.files
            }
        }
    }

    Rectangle {
        id: bar

        // Large text or a narrow pane: **Cancel setup** stands under the others.
        readonly property real room: width - 2 * Theme.space6
        readonly property bool stacked:
            cancel.implicitWidth + Theme.space4 + forward.oneRow > room

        anchors.left: parent.left
        anchors.right: parent.right
        anchors.bottom: parent.bottom
        height: (stacked ? forward.height + Theme.space2 + cancel.height
                         : Math.max(forward.height, cancel.height)) + 2 * Theme.space4
        color: Theme.surface
        bottomLeftRadius: Theme.windowCorner
        bottomRightRadius: Theme.windowCorner

        Rectangle {
            width: parent.width
            height: Theme.lineWidth
            color: Theme.line
        }

        ActionButton {
            id: cancel

            objectName: "cancelSetup"
            x: Theme.space6
            y: bar.stacked ? forward.y + forward.height + Theme.space2
                           : (bar.height - height) / 2
            variant: Button.Quiet
            spec: page.setup.cancel
            onRequested: action => page.accounts.act(action)
        }

        Flow {
            id: forward

            readonly property real oneRow: start.implicitWidth
                + (another.wanted ? another.implicitWidth + spacing : 0)

            x: bar.width - width - Theme.space6
            y: bar.stacked ? Theme.space4 : (bar.height - height) / 2
            width: Math.min(oneRow, bar.room)
            spacing: Theme.space2

            ActionButton {
                id: another

                objectName: "anotherAccount"
                spec: page.setup.another
                onRequested: action => page.accounts.act(action)
            }

            ActionButton {
                id: start

                objectName: "continue"
                variant: Button.Primary
                // Off, not gone, while there is no folder to go on with.
                enabled: page.setup.canStart
                spec: page.setup.start
                description: page.setup.note
                onRequested: action => page.accounts.act(action)
            }
        }
    }
}
