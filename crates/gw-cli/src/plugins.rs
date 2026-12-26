//! The plugins `gwcli` has: those that need no window.

use gw_plugin_headless::{
    Commands, HeadlessRegistry, ParamValues, Recipe, RecipeStep, values_from_text,
};

/// What the plugins register: the file formats, and the commands steps run.
pub(crate) fn registry() -> HeadlessRegistry {
    let mut registry = HeadlessRegistry::default();
    registry.add(&gw_plugin_formats::plugin());
    registry.add(&gw_plugin_edit_menu::plugin());
    registry.add(&gw_plugin_decimate::plugin());
    registry.add(&gw_plugin_attributes::headless());
    registry
}

/// The step `text` names, a command and its values: `decimate percent=25`.
pub(crate) fn command_step(text: &str) -> Result<Recipe, String> {
    let text = text.trim();
    let (name, given) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
    let commands = registry().commands;
    let (id, command) = commands
        .find(name)
        .map_err(|e| format!("{e} (gwcli commands lists them)"))?;
    let step = RecipeStep {
        command: id.into(),
        with: values_from_text(command.params(), given)?,
    };
    checked(Recipe::new(vec![step]), &commands)
}

/// The recipe in the file at `path`.
pub(crate) fn recipe_file(path: &str) -> Result<Recipe, String> {
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    checked(Recipe::from_json(&text)?, &registry().commands)
}

/// `recipe`, if `gwcli` can run it: so a mistake shows before any file is
/// read, rather than after an hour's steps.
fn checked(recipe: Recipe, commands: &Commands) -> Result<Recipe, String> {
    for step in recipe.ready(commands)? {
        if let Some(instead) = step.command.without_gpu(&step.values) {
            return Err(format!(
                "{} would train the splats on the GPU, which gwcli can't: give it {instead}",
                step.command.about().name
            ));
        }
    }
    Ok(recipe)
}

/// Prints the commands, each with its parameters, what they take and their
/// defaults.
pub(crate) fn list() {
    let commands = registry().commands;
    for (id, command) in commands.iter() {
        println!("{id}\n    {}", command.about().description);
        let defaults: ParamValues = command.defaults();
        for param in command.params() {
            let default = match defaults.get(param.id) {
                Some(value) => format!("; {value} by default"),
                None => String::new(),
            };
            println!("    {}: {}{default}", param.id, param.kind.takes());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mistakes_in_a_command_show_before_it_runs() {
        assert!(command_step("decimate percent=25 refine=false").is_ok());
        assert!(command_step("gausswerk.edit-menu/hide-selected").is_ok());
        for (text, says) in [
            ("decimat", "there's no command decimat"),
            ("decimate percent=0 refine=false", "`percent` is"),
            ("decimate percent=25", "give it refine=false"),
            ("hide-selected now=true", "it takes no parameters"),
        ] {
            let error = command_step(text).expect_err(text);
            assert!(error.contains(says), "{text}: {error}");
        }
    }
}
