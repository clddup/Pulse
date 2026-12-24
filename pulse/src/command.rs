use std::fmt::Write;

// No Debug: launch arguments may contain credentials.
pub struct CommandLine {
    pub full: String,
    pub preview: String,
}

impl CommandLine {
    pub fn new(argv: Vec<Vec<u8>>) -> Self {
        let mut full = String::new();
        let mut preview = String::new();
        for (i, bytes) in argv.iter().enumerate() {
            if i > 0 {
                full.push(' ');
                preview.push(' ');
            }
            quote(&mut full, bytes);
            // Show only simple program names and long option names. Even
            // positional arguments and rewritten process titles can be secrets.
            let arg = std::str::from_utf8(bytes).unwrap_or_default();
            let name = arg.split('=').next().unwrap_or_default();
            if i == 0 && !arg.is_empty() && arg.bytes().all(simple) {
                preview.push_str(arg);
            } else if i > 0 && name.starts_with("--") && name.bytes().all(simple) {
                preview.push_str(name);
                if name.len() < arg.len() {
                    preview.push_str("=••••");
                }
            } else {
                preview.push_str("••••");
            }
        }
        Self { full, preview }
    }
}

fn simple(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b"/._-+".contains(&b)
}

// Preserve argv boundaries, including empty arguments. Escape non-text
// bytes in zsh ANSI-C quotes instead of introducing replacement characters.
fn quote(out: &mut String, bytes: &[u8]) {
    if let Ok(s) = std::str::from_utf8(bytes)
        && !s.chars().any(char::is_control)
    {
        if !s.is_empty() && s.bytes().all(simple) {
            out.push_str(s);
        } else {
            out.push('\'');
            out.push_str(&s.replace('\'', "'\\''"));
            out.push('\'');
        }
    } else {
        out.push_str("$'");
        for b in bytes {
            write!(out, "\\x{b:02x}").unwrap();
        }
        out.push('\'');
    }
}

#[test]
fn quotes_each_argument_and_conceals_values() {
    let cmd = CommandLine::new(vec![
        b"node".to_vec(),
        b"it's here".to_vec(),
        vec![],
        "中文".as_bytes().to_vec(),
        b"--key=demo".to_vec(),
        b"--value".to_vec(),
        b"$(demo)".to_vec(),
        vec![10, 255],
    ]);
    assert_eq!(
        cmd.preview,
        "node •••• •••• •••• --key=•••• --value •••• ••••"
    );
    assert_eq!(
        cmd.full,
        r"node 'it'\''s here' '' '中文' '--key=demo' --value '$(demo)' $'\x0a\xff'"
    );
}
