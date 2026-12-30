//! The desktop owns the sampler. Each IPC exchange reads at most one immutable snapshot.
mod ipc;
mod query;
pub use ipc::{Server, request};
mod connections;
pub use connections::TCP_STATES;
mod context;
mod inventory;
mod memory;
mod ranking;
pub use context::Sources;

/// Display only. Client metadata is self-reported, never used for authorization.
pub fn client_label(raw: &str) -> String {
    raw.trim()
        .chars()
        .filter(|c| c.is_alphanumeric() || " ._-()".contains(*c))
        .take(48)
        .collect::<String>()
        .trim()
        .to_owned()
}

#[test]
fn labels_cannot_inject_lines_or_direction_overrides() {
    assert_eq!(
        client_label("  Test\n\0\u{202e} 测试 _-1  "),
        "Test 测试 _-1"
    );
    assert_eq!(client_label(&"名".repeat(300)).chars().count(), 48);
}
