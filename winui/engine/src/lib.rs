// The shared catalog and plan use only these two non-window services of pulse_ui.
extern crate self as pulse_ui;

#[path = r"..\..\..\src\catalog.rs"]
pub mod catalog;
#[path = r"..\..\..\src\managers.rs"]
pub mod managers;
#[path = r"..\..\..\src\plan.rs"]
pub mod plan;
pub mod store;
pub use store::save;

pub struct TextFilter(String);

impl TextFilter {
    pub fn new(query: &str) -> Self {
        Self(query.trim().to_lowercase())
    }

    pub fn matches(&mut self, text: &str) -> bool {
        self.0.is_empty() || text.to_lowercase().contains(&self.0)
    }
}
