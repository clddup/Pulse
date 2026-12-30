//! On-demand inventory. Keep labels and values, not a JSON map per record.
//! The desktop host materializes JSON only for the page sent to a client.
use serde::Serialize;

#[derive(Default, Serialize)]
pub struct Inventory {
    pub items: Vec<Item>,
    pub checked: Vec<&'static str>,
    pub unavailable: Vec<&'static str>,
    pub skipped: usize,
}

#[derive(Serialize, PartialEq, Eq)]
pub struct Item {
    pub scope: &'static str,
    pub label: String,
    pub source: &'static str,
    #[serde(flatten)]
    pub details: Details,
}

#[derive(Serialize, PartialEq, Eq)]
#[serde(untagged)]
pub enum Details {
    Service {
        pid: Option<i32>,
        state: &'static str,
        last_status: Option<i32>,
    },
    Startup {
        kind: &'static str,
        enabled: &'static str,
        #[serde(skip_serializing_if = "Option::is_none")]
        enabled_source: Option<&'static str>,
        triggers: Vec<String>,
    },
}
