// A row of Settings with a switch, as the Rust side describes it (`SwitchView` in
// app/src/accounts/view.rs).
import QtQuick
import io.github.dogusp.AsyaDrive

SettingRow {
    id: row

    // `{known, on, held, busy, line, warning, details, retry}`.
    required property var setting
    // The switch's name for `Accounts.setSwitch`.
    required property string setsSwitch

    objectName: setsSwitch + "Row"
    line: setting.line
    warning: setting.warning
    details: setting.details
    retry: setting.retry
    onWordsClicked: toggle.flip()

    Switch {
        id: toggle

        objectName: row.setsSwitch
        name: row.label
        description: row.spoken
        enabled: !row.setting.held
        known: row.setting.known
        on: row.setting.on
        busy: row.setting.busy
        onTurned: on => row.accounts.setSwitch(row.setsSwitch, on)
    }
}
