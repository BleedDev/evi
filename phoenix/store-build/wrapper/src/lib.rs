//! evi.rest's wrapper: the export Evi loads, around the plugin's own (safe) code
#[no_mangle]
pub unsafe extern "C" fn evi_plugin(host: *const evi_plugin::Host) -> *const evi_plugin::Vtable {
    evi_plugin::__export::<plugin::__EviPlugin>(host)
}
