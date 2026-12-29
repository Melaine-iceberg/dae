pragma ComponentBehavior: Bound
import QtQuick
import dae 1.0

// Shared inline rename overlay mounted inside `FileList.qml`'s Loader.
Item {
    id: inlineRename

    property string renamePath: ""
    property string renameOriginalName: ""
    property string renameExtension: ""
    property bool renameIsDir: false
    property string renameError: ""

    signal draftEdited(string text)
    signal commitRequested()
    signal cancelRequested()

    /// The selection the field opens with: the stem only, so
    /// typing replaces the name but keeps `.qml`/`.rs`/`.png`.
    function openField(): void {
        if (inlineRename.renamePath === "")
            return
        const fileName = inlineRename.renameOriginalName
        renameInput.text = fileName
        inlineRename.draftEdited(fileName)
        const shown = ExplorerPrefs.showExtensions
            && inlineRename.renameExtension !== "" && !inlineRename.renameIsDir
        const stemLength = shown
            ? fileName.length - inlineRename.renameExtension.length - 1
            : fileName.length
        renameInput.forceActiveFocus()
        renameInput.select(0, Math.max(1, stemLength))
    }

    Component.onCompleted: Qt.callLater(inlineRename.openField)

    onRenamePathChanged: {
        if (inlineRename.renamePath !== "")
            Qt.callLater(inlineRename.openField)
    }

    Rectangle {
        id: renameWell
        x: 0
        /// The conflict hint sits to the right of the field, so
        /// the field yields it the same room a warning suffix
        /// would take. Otherwise the z:4 well paints over the
        /// text and the red border is all the user sees.
        width: Math.max(0, parent.width
            - (renameErrorText.visible ? renameErrorText.width + 8 : 0))
        height: Theme.controlSm
        anchors.verticalCenter: parent.verticalCenter
        radius: Theme.radiusSm
        color: Theme.field
        border.width: 2
        border.color: inlineRename.renameError !== "" ? Theme.danger : Theme.accent

        TextInput {
            id: renameInput

            anchors.fill: parent
            anchors.leftMargin: 5
            anchors.rightMargin: 5
            verticalAlignment: TextInput.AlignVCenter
            color: Theme.ink
            selectionColor: Theme.accent
            selectedTextColor: Theme.inkOnAccent
            font.family: Theme.uiFamily
            font.pixelSize: Theme.typeBody
            selectByMouse: true
            clip: true
            text: ""

            Accessible.role: Accessible.EditableText
            Accessible.name: qsTranslate("FileList", "重命名 %1").arg(inlineRename.renameOriginalName)

            onTextEdited: inlineRename.draftEdited(text)
            onAccepted: inlineRename.commitRequested()
            /// A click outside the field confirms what is typed,
            /// the way a file manager's rename always has; Escape
            /// is the one gesture that discards it.
            onActiveFocusChanged: {
                if (!activeFocus && inlineRename.renamePath !== "")
                    inlineRename.commitRequested()
            }

            Keys.onEscapePressed: inlineRename.cancelRequested()
            Keys.onReturnPressed: inlineRename.commitRequested()
            Keys.onEnterPressed: inlineRename.commitRequested()
        }
    }

    /// §10.4: the conflict is reported before Enter, in the row's
    /// own trailing gap. It replaces the warning suffix, which the
    /// rename is about to change anyway.
    Text {
        id: renameErrorText
        visible: inlineRename.renameError !== ""
        anchors.right: parent.right
        anchors.verticalCenter: parent.verticalCenter
        text: inlineRename.renameError
        color: Theme.danger
        font.pixelSize: Theme.typeMicro
        textFormat: Text.PlainText
        elide: Text.ElideRight
        /// Never take more than the trailing half of the name cell:
        /// the field the user is typing in has to stay usable.
        width: Math.min(implicitWidth, Math.max(0, parent.width * 0.45))
        /// The hint is the explanation for the field's red border;
        /// it has to paint above that border rather than under it.
        z: 5
        Accessible.role: Accessible.StaticText
        Accessible.name: text
    }
}
