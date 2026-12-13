//! Every one of these declarations is fake; the ones below are real.
//!
//! The traps this file pins: nested block comments, raw strings whose hash
//! count decides their terminator, char literals versus lifetimes, and a
//! doc-comment example that would parse as a declaration.

// fn from_a_line_comment() {}

/* fn from_a_block_comment() {} */

/* outer /* inner: fn from_the_nested_comment() {} */ still a comment */

/// ```rust
/// struct FromADocExample { x: u8 }
/// impl FromADocExample { fn also_fake() {} }
/// ```
pub struct RealStruct {
    pub x: u8,
}

pub const RAW_HASHES: &str = r#"struct FakeFromRaw { x: " }"#;

pub const RAW_BYTES: &[u8] = br##"fn fake_from_raw_bytes() {} "##;

pub const RAW_PLAIN: &str = r"enum FakeFromPlainRaw { A }";

pub const ORDINARY: &str = "fn fake_from_a_string() {}";

pub const MULTILINE: &str = "CREATE TABLE persons (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL
)";

pub fn lifetimes<'a, T>(x: &'a T) -> &'a T
where
    T: Clone,
{
    x
}

pub fn chars(c: char) -> bool {
    c == 'q' || c == '\n' || c == 'é' || c == '🙂' || c == '\''
}

pub fn labelled() {
    'outer: loop {
        break 'outer;
    }
}

pub const GENERIC: usize = {
    let n: Vec<Vec<u8>> = Vec::new();
    n.len()
};

fn real_after_all_the_noise() {}

extern "C" {
    fn not_a_module_item();
    static NOT_A_MODULE_STATIC: u8;
}

thread_local! {
    static NOT_A_MODULE_TLS: u8 = 0;
}
