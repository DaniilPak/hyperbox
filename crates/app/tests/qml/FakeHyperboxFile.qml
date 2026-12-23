import QtQuick

// HyperboxFile with no service behind it: a test gives its states and reads what was asked.
QtObject {
    id: root
    property string exportState: "{}"
    property string importState: "{}"
    property string restoreState: "{}"
    // Every call: [name, …arguments].
    property var calls: []
    readonly property var last: calls[calls.length - 1] ?? []

    function exports(state) { exportState = JSON.stringify(state) }
    function imports(state) { importState = JSON.stringify(Object.assign({ file: "Hyperbox 2026-12-23.hyperbox" }, state)) }
    function restores(state) { restoreState = JSON.stringify(state) }
    function note(...call) { calls = calls.concat([call]) }

    function exportFile(choice, settings) { note("exportFile", JSON.parse(choice), JSON.parse(settings)) }
    function exportAgain() { note("exportAgain") }
    function stopExport() { note("stopExport") }
    function closeExport() { note("closeExport"); exportState = "{}" }
    function openFile(file, password) { note("openFile", String(file), password) }
    function importFile(take, settings) { note("importFile", JSON.parse(take), JSON.parse(settings)) }
    function stopImport() { note("stopImport") }
    function closeFile() { note("closeFile"); importState = "{}" }
    function pauseRestore(paused) { note("pauseRestore", paused) }
    function showInFolder(file) { note("showInFolder", file) }
}
