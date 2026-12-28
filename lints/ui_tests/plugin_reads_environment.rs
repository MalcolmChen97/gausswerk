//! A plugin that reads the environment.

fn reads() {
    let _ = std::env::var("SPLATS");
    let _ = std::env::var_os("SPLATS").is_some();
    let _ = std::env::vars();
    // Known as the plugin is built.
    let _ = option_env!("SPLATS");
    let _ = std::env::consts::OS;
}

#[expect(plugin_reads_environment, reason = "a test of exceptions")]
fn says_why() {
    let _ = std::env::var("SPLATS");
}

fn main() {}
