import QtQuick
import Hyperbox
import Hyperbox.Ui

// "Spelling ›" in a draft's More menu: Off and the language of each installed dictionary. The
// choice applies to every draft and is remembered (`chosen`: a code or "off").
Menu {
    id: root
    objectName: "spellingLanguageMenu"
    title: qsTr("Spelling")
    cardWidth: 232
    signal chosen(string choice)

    readonly property var codes: JSON.parse(Spelling.languages)
    // The language's own name ("Deutsch"), with its country when two dictionaries share it.
    function label(code) {
        const locale = Qt.locale(code)
        if (locale.name === "C") return code
        const same = codes.filter(c => Qt.locale(c).nativeLanguageName === locale.nativeLanguageName).length > 1
        return same ? qsTr("%1 (%2)").arg(locale.nativeLanguageName).arg(locale.nativeTerritoryName) : locale.nativeLanguageName
    }

    MenuItem {
        objectName: "spellingOff"
        text: qsTr("Off")
        checkable: true
        checked: Spelling.choice === "off"
        // A click toggles the check: it follows the choice again.
        onTriggered: {
            checked = Qt.binding(() => Spelling.choice === "off")
            root.chosen("off")
        }
    }
    MenuSeparator {}
    Repeater {
        model: root.codes
        delegate: MenuItem {
            required property string modelData
            objectName: "spellingLanguage"
            text: root.label(modelData)
            checkable: true
            checked: Spelling.choice !== "off" && Spelling.language === modelData
            onTriggered: {
                checked = Qt.binding(() => Spelling.choice !== "off" && Spelling.language === modelData)
                root.chosen(modelData)
            }
        }
    }
}
