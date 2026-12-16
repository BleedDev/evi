// The plugin's own files replace this folder
pub struct Placeholder;
impl evi_plugin::Plugin for Placeholder { fn new(_: evi_plugin::Evi) -> Self { Placeholder } }
evi_plugin::export!(Placeholder);
