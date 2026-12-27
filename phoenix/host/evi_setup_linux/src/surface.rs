//! evi_core's own way to ask the running Evi (`control::ask`).

#[path = "../../evi_core/src/surface/control.rs"]
pub mod control;

// What the Evi that answers does, which this program never is
fn open_now(_tab: Option<&str>) -> Result<(), String> {
    Err("this isn't Evi".into())
}

fn shown() -> bool {
    false
}
