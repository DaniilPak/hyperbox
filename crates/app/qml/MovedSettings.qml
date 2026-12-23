import QtQuick
import Hyperbox

// The settings that a Hyperbox file can hold (docs/adr/0030; `migrate/file/settings.rs` names
// them and checks each value). The window's Settings objects have the live values, so an export
// asks here for all of them, and an import gives the ones to change back.
//     MovedSettings { stores: ({ appearance: … }); onWritten: …; onChanged: … }
AgentSettings {
    id: root

    // Every value, as JSON: { "category/key": value }. One that was never set is null.
    function all() {
        const values = {}
        for (const key of JSON.parse(HyperboxFile.settingKeys)) {
            const [category, name] = key.split("/")
            values[key] = root.read(category, name)
        }
        return JSON.stringify(values)
    }
    // Writes what an import changes, and shows it at once. The themes first: a setting can name one
    // that came in with it.
    function bring(values) {
        const list = Object.entries(values).map(([key, value]) => [...key.split("/"), value])
        if (list.length === 0) return
        Themes.reload()
        root.write(list)
    }
}
