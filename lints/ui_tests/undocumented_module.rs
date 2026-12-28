// A comment, but not what the file is for.

/// Says so above its `mod`, which a reader of the file doesn't see.
#[path = "auxiliary/undocumented.rs"]
mod undocumented;

#[path = "auxiliary/egui.rs"]
mod documented;

mod in_this_file {}

fn main() {}
