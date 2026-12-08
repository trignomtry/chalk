//! The source policy for Chalk Build applications.
//!
//! This is a *fast pre-filter*, not the security boundary. It exists to refuse the things that
//! have no business in a small application (`unsafe`, `include_str!`, `#[path]`, linker and
//! export attributes, extern blocks, procedural macros, …) with a clear message that the
//! generator can use to fix its code. The real boundaries are the OS sandbox around `rustc` and
//! the Wasmtime sandbox around the result; a bypass of this scanner must not matter to either.
//!
//! The scanner tokenises the source (skipping comments, strings and character literals) so
//! that forbidden words inside text do not trigger it, and raw identifiers (`r#unsafe`) cannot
//! hide a keyword.

use crate::protocol::Diagnostic;

/// Macros that read files, the environment or emit raw assembly at compile time.
const FORBIDDEN_MACROS: &[&str] = &[
    "include",
    "include_str",
    "include_bytes",
    "env",
    "option_env",
    "asm",
    "global_asm",
    "naked_asm",
    "concat_idents",
    "trace_macros",
    "log_syntax",
];

/// Attributes (or attribute arguments) that change linking, symbol export, crate shape, file
/// loading or feature gates.
const FORBIDDEN_ATTRS: &[&str] = &[
    "path",
    "feature",
    "no_mangle",
    "export_name",
    "link",
    "link_name",
    "link_section",
    "linkage",
    "used",
    "global_allocator",
    "panic_handler",
    "no_std",
    "no_main",
    "no_core",
    "no_implicit_prelude",
    "recursion_limit",
    "type_length_limit",
    "crate_type",
    "crate_name",
    "plugin",
    "start",
    "windows_subsystem",
    "naked",
    "target_feature",
    "instruction_set",
    "proc_macro",
    "proc_macro_derive",
    "proc_macro_attribute",
    "test",
    "bench",
];

/// `std::<module>` paths that have no meaning inside the sandbox.
const FORBIDDEN_STD_MODULES: &[&str] = &[
    "fs", "net", "process", "env", "thread", "os", "arch", "intrinsics", "ffi",
];

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Ident(String),
    Punct(char),
    Other,
}

struct Lexed {
    toks: Vec<(Tok, u32)>,
}

fn lex(src: &str) -> Lexed {
    let b: Vec<char> = src.chars().collect();
    let mut i = 0usize;
    let mut line = 1u32;
    let mut toks = Vec::new();
    while i < b.len() {
        let c = b[i];
        if c == '\n' {
            line += 1;
            i += 1;
            continue;
        }
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        // Comments.
        if c == '/' && b.get(i + 1) == Some(&'/') {
            while i < b.len() && b[i] != '\n' {
                i += 1;
            }
            continue;
        }
        if c == '/' && b.get(i + 1) == Some(&'*') {
            let mut depth = 1;
            i += 2;
            while i < b.len() && depth > 0 {
                if b[i] == '\n' {
                    line += 1;
                }
                if b[i] == '/' && b.get(i + 1) == Some(&'*') {
                    depth += 1;
                    i += 2;
                } else if b[i] == '*' && b.get(i + 1) == Some(&'/') {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            continue;
        }
        // Raw strings: r"…", r#"…"#, br"…".
        let raw_start = if c == 'r' {
            Some(i)
        } else if c == 'b' && b.get(i + 1) == Some(&'r') {
            Some(i + 1)
        } else {
            None
        };
        if let Some(r) = raw_start {
            let mut j = r + 1;
            let mut hashes = 0;
            while b.get(j) == Some(&'#') {
                hashes += 1;
                j += 1;
            }
            if b.get(j) == Some(&'"') {
                j += 1;
                'raw: while j < b.len() {
                    if b[j] == '\n' {
                        line += 1;
                    }
                    if b[j] == '"' {
                        let mut k = 0;
                        while k < hashes && b.get(j + 1 + k) == Some(&'#') {
                            k += 1;
                        }
                        if k == hashes {
                            j += 1 + hashes;
                            break 'raw;
                        }
                    }
                    j += 1;
                }
                toks.push((Tok::Other, line));
                i = j;
                continue;
            }
        }
        // Normal and byte strings.
        if c == '"' || (c == 'b' && b.get(i + 1) == Some(&'"')) {
            i += if c == 'b' { 2 } else { 1 };
            while i < b.len() {
                match b[i] {
                    '\\' => i += 2,
                    '"' => {
                        i += 1;
                        break;
                    }
                    '\n' => {
                        line += 1;
                        i += 1;
                    }
                    _ => i += 1,
                }
            }
            toks.push((Tok::Other, line));
            continue;
        }
        // Character literal or lifetime.
        if c == '\'' {
            if b.get(i + 1) == Some(&'\\') {
                i += 2;
                while i < b.len() && b[i] != '\'' {
                    i += 1;
                }
                i += 1;
                toks.push((Tok::Other, line));
                continue;
            }
            if b.get(i + 2) == Some(&'\'') {
                i += 3;
                toks.push((Tok::Other, line));
                continue;
            }
            // A lifetime: skip the quote, the identifier is lexed next.
            i += 1;
            continue;
        }
        if c.is_alphabetic() || c == '_' {
            let mut j = i;
            // Raw identifiers: r#name.
            if c == 'r' && b.get(i + 1) == Some(&'#') && b.get(i + 2).is_some_and(|x| x.is_alphabetic() || *x == '_') {
                j = i + 2;
            }
            let start = j;
            while j < b.len() && (b[j].is_alphanumeric() || b[j] == '_') {
                j += 1;
            }
            toks.push((Tok::Ident(b[start..j].iter().collect()), line));
            i = j;
            continue;
        }
        if c.is_ascii_digit() {
            while i < b.len() && (b[i].is_alphanumeric() || b[i] == '_' || b[i] == '.') {
                // Stop before `..` ranges and method calls on integers.
                if b[i] == '.' && !b.get(i + 1).is_some_and(|x| x.is_ascii_digit()) {
                    break;
                }
                i += 1;
            }
            toks.push((Tok::Other, line));
            continue;
        }
        toks.push((Tok::Punct(c), line));
        i += 1;
    }
    Lexed { toks }
}

fn policy(line: u32, message: impl Into<String>) -> Diagnostic {
    Diagnostic {
        level: "policy".into(),
        message: message.into(),
        line: Some(line),
    }
}

/// Checks `source` against the application policy. An empty result means it may be compiled.
pub fn check(source: &str, max_source_bytes: u64) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    if source.trim().is_empty() {
        return vec![policy(1, "The source file is empty.")];
    }
    if source.len() as u64 > max_source_bytes {
        return vec![policy(
            1,
            format!("The source is {} bytes; the limit is {max_source_bytes}.", source.len()),
        )];
    }
    if source.contains('\0') {
        return vec![policy(1, "The source contains a NUL byte.")];
    }
    let Lexed { toks } = lex(source);
    let ident = |i: usize| match toks.get(i) {
        Some((Tok::Ident(s), _)) => Some(s.as_str()),
        _ => None,
    };
    let punct = |i: usize, c: char| matches!(toks.get(i), Some((Tok::Punct(p), _)) if *p == c);

    let mut i = 0;
    while i < toks.len() {
        let line = toks[i].1;
        if let Some(name) = ident(i) {
            match name {
                "unsafe" => out.push(policy(
                    line,
                    "`unsafe` is not allowed. Write safe Rust; the SDK already provides everything the host offers.",
                )),
                "extern" => out.push(policy(
                    line,
                    "`extern` is not allowed. Applications talk to Chalk only through chalk_sdk.",
                )),
                "proc_macro" => out.push(policy(line, "Procedural macros are not available.")),
                "mod" => {
                    // `mod name;` would load another file.
                    if ident(i + 1).is_some() && punct(i + 2, ';') {
                        out.push(policy(
                            line,
                            "File modules (`mod name;`) are not allowed. Keep everything in one file; inline `mod name { … }` is fine.",
                        ));
                    }
                }
                "std" | "core" | "alloc" => {
                    if punct(i + 1, ':') && punct(i + 2, ':') {
                        if let Some(next) = ident(i + 3) {
                            if FORBIDDEN_STD_MODULES.contains(&next) {
                                out.push(policy(
                                    line,
                                    format!("`{name}::{next}` is not available inside the sandbox."),
                                ));
                            }
                        }
                    }
                }
                _ => {}
            }
            if punct(i + 1, '!') && FORBIDDEN_MACROS.contains(&name) {
                out.push(policy(
                    line,
                    format!("The `{name}!` macro is not allowed (it reads files, the environment or raw assembly at compile time)."),
                ));
            }
        }
        // Attributes: `#[…]` and `#![…]`. Every identifier inside is checked.
        if punct(i, '#') {
            let mut j = i + 1;
            if punct(j, '!') {
                j += 1;
            }
            if punct(j, '[') {
                let mut depth = 0i32;
                let mut k = j;
                while k < toks.len() {
                    match &toks[k].0 {
                        Tok::Punct('[') => depth += 1,
                        Tok::Punct(']') => {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        Tok::Ident(name) if FORBIDDEN_ATTRS.contains(&name.as_str()) => {
                            out.push(policy(
                                toks[k].1,
                                format!("The attribute `{name}` is not allowed."),
                            ));
                        }
                        _ => {}
                    }
                    k += 1;
                }
            }
        }
        i += 1;
    }
    out.dedup_by(|a, b| a.line == b.line && a.message == b.message);
    out.truncate(20);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const OK: &str = r##"
        use chalk_sdk::prelude::*;
        // unsafe and include_str! are only mentioned in comments and strings
        const NOTE: &str = "unsafe extern include_str!(\"x\") #[no_mangle]";
        struct A;
        impl App for A {
            fn handle(_cx: &mut Cx, ev: Event) -> Result<Json, String> {
                let c = 'x';
                let r = r#"raw unsafe"#;
                let _ = (c, r, ev);
                Ok(json!({"ok": true}))
            }
        }
        export!(A);
    "##;

    fn msgs(src: &str) -> Vec<String> {
        check(src, 1 << 20).into_iter().map(|d| d.message).collect()
    }

    #[test]
    fn clean_source_passes() {
        assert!(msgs(OK).is_empty(), "{:?}", msgs(OK));
    }

    #[test]
    fn forbidden_constructs_are_refused() {
        for bad in [
            "fn f() { unsafe { } }",
            "extern \"C\" { fn x(); }",
            "extern crate proc_macro;",
            "const S: &str = include_str!(\"/etc/passwd\");",
            "const S: &[u8] = include_bytes!(\"a\");",
            "const S: &str = env!(\"HOME\");",
            "#[path = \"/etc/passwd\"] mod m;",
            "mod other;",
            "#![feature(core_intrinsics)]",
            "#[no_mangle] pub fn f() {}",
            "#[export_name = \"x\"] pub fn f() {}",
            "#![recursion_limit = \"999999\"]",
            "#[link(name = \"c\")] fn f() {}",
            "fn f() { let r#unsafe = 1; unsafe {} }",
            "use std::fs::read;",
            "fn f() { std::process::exit(1) }",
            "#[cfg_attr(all(), path = \"x\")] mod m {}",
        ] {
            assert!(!msgs(bad).is_empty(), "should refuse: {bad}");
        }
    }

    #[test]
    fn raw_identifier_cannot_hide_a_keyword() {
        assert!(!msgs("fn f() { r#unsafe { } }").is_empty());
    }

    #[test]
    fn size_limit_is_enforced() {
        let big = "a".repeat(100);
        assert!(!check(&big, 10).is_empty());
        assert!(!check("   ", 10).is_empty());
    }

    #[test]
    fn inline_modules_and_lifetimes_are_fine() {
        assert!(msgs("mod helpers { pub fn f<'a>(x: &'a str) -> &'a str { x } }").is_empty());
    }
}
