//! Descriptions, which are sentences, and names, which aren't.

struct Response;

impl Response {
    fn on_hover_text(self, _: impl Into<String>) -> Self {
        self
    }
    fn on_disabled_hover_text(self, _: &str) -> Self {
        self
    }
}

trait Tool {
    fn hint(&self) -> Option<&str>;
    fn description(&self) -> Option<&str>;
    fn name(&self) -> &str;
}

struct Paint {
    erases: bool,
}

impl Tool for Paint {
    fn hint(&self) -> Option<&str> {
        Some("Drag to paint the splats")
    }
    fn description(&self) -> Option<&str> {
        match self.erases {
            true => Some("Takes the paint off again"),
            false => Some("Paints splats."),
        }
    }
    fn name(&self) -> &str {
        "Paint all the splats"
    }
}

// Not a description the app shows as one: an item of a list, say.
impl Paint {
    fn description(self) -> &'static str {
        "Paint all the splats"
    }
}

fn tooltips(on: bool) {
    Response.on_hover_text("Paints the splats");
    Response.on_hover_text("Paints the splats.");
    Response.on_hover_text("Paint splats");
    Response.on_hover_text(format!("Paints {} splats", 2));
    Response.on_disabled_hover_text("Nothing is selected");
    Response.on_hover_text(if on { "Hides the splats" } else { "Shows the splats." });
}

fn says_why() {
    #[expect(description_without_full_stop, reason = "a test of exceptions")]
    Response.on_hover_text("Paints the splats");
}

fn main() {}
