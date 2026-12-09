//! A small, forgiving shell parser used only to *classify* commands, never to run them.
//!
//! It understands enough POSIX/bash to make evasion hard: quoting and escapes (including `$'…'`),
//! `;`, `&&`, `||`, `|`, `&`, newlines, subshells, `$(…)`, backticks, `${…}`, process
//! substitution, heredocs, here-strings, redirections, brace expansion (`{rm,-rf,~}`), leading
//! `VAR=value` assignments and control-flow keywords. Everything that would be *executed* ends up
//! as a flat list of [`Command`]s, nested substitutions included.

const MAX_SUBST_DEPTH: usize = 24;
const MAX_BRACE_RESULTS: usize = 256;

/// One shell word with quoting removed.
#[derive(Debug, Clone, Default)]
pub(super) struct Word {
    /// The text after quote removal. Variable references stay textual (`$HOME/x`); command
    /// substitutions appear as `$(…)` placeholders.
    pub text: String,
    /// The value is not known statically: it contains a variable, substitution or arithmetic.
    pub dynamic: bool,
    /// Contains an unquoted `*`, `?` or `[`.
    pub glob: bool,
    /// Any quoting or escaping was present.
    pub quoted: bool,
    /// Contains a substitution that runs a network fetch tool (`curl`, `wget`, …).
    pub remote_subst: bool,
}

impl Word {
    pub fn plain(text: &str) -> Word {
        Word { text: text.to_string(), ..Word::default() }
    }
    pub fn dynamic_placeholder() -> Word {
        Word { text: "$(…)".to_string(), dynamic: true, ..Word::default() }
    }
}

/// A redirection that opens a file: `>`, `>>`, `>|`, `<>` (write) or `<` (read).
#[derive(Debug, Clone)]
pub(super) struct Redirect {
    pub op: &'static str,
    pub target: Word,
}

impl Redirect {
    pub fn writes(&self) -> bool {
        self.op != "<"
    }
}

/// One simple command.
#[derive(Debug, Clone, Default)]
pub(super) struct Command {
    pub words: Vec<Word>,
    /// Leading `NAME=value` assignments (they run before the command).
    pub assignments: Vec<(String, Word)>,
    pub redirects: Vec<Redirect>,
    /// Indices into [`Parsed::bodies`] of heredocs attached to this command.
    pub heredocs: Vec<usize>,
    pub here_strings: Vec<Word>,
    pub piped_from_prev: bool,
    pub piped_to_next: bool,
    /// Found inside a `$(…)`, backticks or process substitution.
    pub in_subst: bool,
}

#[derive(Debug, Default)]
pub(super) struct Parsed {
    pub commands: Vec<Command>,
    pub bodies: Vec<String>,
    /// False when the input was malformed (unbalanced quote or parenthesis, runaway nesting).
    pub ok: bool,
}

struct Pending {
    slot: usize,
    delim: String,
    strip_tabs: bool,
    quoted: bool,
}

#[derive(Default)]
struct State {
    commands: Vec<Command>,
    bodies: Vec<String>,
    pending: Vec<Pending>,
    ok: bool,
    subst_depth: usize,
}

/// Parse `src` into the list of commands it would run.
pub(super) fn parse(src: &str) -> Parsed {
    let mut st = State { ok: true, ..State::default() };
    let mut p = Parser::new(src);
    p.parse_list(&mut st, None);
    Parsed { commands: st.commands, bodies: st.bodies, ok: st.ok }
}

/// Is this a network fetch tool, for the purpose of spotting `$(curl …)` and `curl … | sh`?
pub(super) fn is_net_fetch(name: &str) -> bool {
    matches!(name, "curl" | "wget" | "fetch" | "http" | "https" | "xh" | "aria2c" | "nc" | "ncat" | "netcat")
}

/// Lower-case base name of a command word (`/bin/RM` becomes `rm`).
pub(super) fn command_basename(w: &Word) -> String {
    let t = w.text.trim_end_matches('/');
    let base = t.rsplit('/').next().unwrap_or(t).to_ascii_lowercase();
    base.strip_suffix(".exe").map(str::to_string).unwrap_or(base)
}

fn commands_fetch_from_network(cmds: &[Command]) -> bool {
    cmds.iter().any(|c| {
        c.words
            .first()
            .map(|w| is_net_fetch(&command_basename(w)))
            .unwrap_or(false)
    })
}

// ───────────────────────────── parser ─────────────────────────────

#[derive(Default)]
struct WordBuilder {
    text: String,
    mask: Vec<bool>, // true when the character was quoted or escaped
    dynamic: bool,
    glob: bool,
    quoted: bool,
    remote: bool,
}

impl WordBuilder {
    fn push(&mut self, c: char, quoted: bool) {
        self.text.push(c);
        self.mask.push(quoted);
    }
    fn push_str(&mut self, s: &str, quoted: bool) {
        for c in s.chars() {
            self.push(c, quoted);
        }
    }
    fn finish(self) -> Vec<Word> {
        let chars: Vec<(char, bool)> = self.text.chars().zip(self.mask.iter().copied()).collect();
        if chars.is_empty() && !self.quoted {
            return Vec::new();
        }
        let mut budget = MAX_BRACE_RESULTS;
        let expanded = expand_braces(&chars, &mut budget);
        let variants = match expanded {
            Some(v) if v.len() > 1 => v,
            _ => vec![chars],
        };
        variants
            .into_iter()
            .map(|cs| Word {
                text: cs.iter().map(|(c, _)| *c).collect(),
                dynamic: self.dynamic,
                glob: self.glob,
                quoted: self.quoted,
                remote_subst: self.remote,
            })
            .collect()
    }
}

/// Bash brace expansion on the unquoted parts of a word. `None` when it would explode.
fn expand_braces(chars: &[(char, bool)], budget: &mut usize) -> Option<Vec<Vec<(char, bool)>>> {
    // Find the first unquoted '{' that has a matching unquoted '}' with a top-level unquoted comma.
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == ('{', false) {
            let mut depth = 0usize;
            let mut commas = Vec::new();
            let mut close = None;
            for (j, &(c, q)) in chars.iter().enumerate().skip(i) {
                if q {
                    continue;
                }
                match c {
                    '{' => depth += 1,
                    '}' => {
                        depth -= 1;
                        if depth == 0 {
                            close = Some(j);
                            break;
                        }
                    }
                    ',' if depth == 1 => commas.push(j),
                    _ => {}
                }
            }
            if let Some(j) = close
                && !commas.is_empty() {
                    let mut bounds = vec![i];
                    bounds.extend(commas);
                    bounds.push(j);
                    let mut out = Vec::new();
                    for w in bounds.windows(2) {
                        let mut candidate: Vec<(char, bool)> = chars[..i].to_vec();
                        candidate.extend_from_slice(&chars[w[0] + 1..w[1]]);
                        candidate.extend_from_slice(&chars[j + 1..]);
                        let nested = expand_braces(&candidate, budget)?;
                        out.extend(nested);
                        if out.len() > *budget {
                            return None;
                        }
                    }
                    return Some(out);
                }
        }
        i += 1;
    }
    Some(vec![chars.to_vec()])
}

struct Parser {
    chars: Vec<char>,
    pos: usize,
}

impl Parser {
    fn new(src: &str) -> Self {
        Parser { chars: src.chars().collect(), pos: 0 }
    }
    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }
    fn peek_at(&self, n: usize) -> Option<char> {
        self.chars.get(self.pos + n).copied()
    }

    fn too_deep(&self, st: &mut State) -> bool {
        if st.subst_depth > MAX_SUBST_DEPTH {
            st.ok = false;
            true
        } else {
            false
        }
    }

    /// Parse commands until the end of input, or until the `)` that closes a `$(`.
    /// Returns whether the expected closer was found (always true when none was expected).
    fn parse_list(&mut self, st: &mut State, closer: Option<char>) -> bool {
        if self.too_deep(st) {
            self.pos = self.chars.len();
            return false;
        }
        let mut cur = Command { in_subst: st.subst_depth > 0, ..Command::default() };
        let mut paren = 0usize;
        while let Some(c) = self.peek() {
            let before = self.pos;
            match c {
                ' ' | '\t' | '\r' => self.pos += 1,
                '\n' => {
                    self.pos += 1;
                    end_command(st, &mut cur, false);
                    self.read_heredoc_bodies(st);
                }
                '\\' if self.peek_at(1) == Some('\n') => self.pos += 2,
                '#' => {
                    while let Some(ch) = self.peek() {
                        if ch == '\n' {
                            break;
                        }
                        self.pos += 1;
                    }
                }
                ';' => {
                    self.pos += 1;
                    if matches!(self.peek(), Some(';') | Some('&')) {
                        self.pos += 1;
                    }
                    end_command(st, &mut cur, false);
                }
                '&' => {
                    if self.peek_at(1) == Some('&') {
                        self.pos += 2;
                        end_command(st, &mut cur, false);
                    } else if self.peek_at(1) == Some('>') {
                        self.pos += 2;
                        if self.peek() == Some('>') {
                            self.pos += 1;
                        }
                        self.finish_redirect(st, &mut cur, ">");
                    } else {
                        self.pos += 1;
                        end_command(st, &mut cur, false);
                    }
                }
                '|' => {
                    if self.peek_at(1) == Some('|') {
                        self.pos += 2;
                        end_command(st, &mut cur, false);
                    } else {
                        self.pos += 1;
                        if self.peek() == Some('&') {
                            self.pos += 1;
                        }
                        end_command(st, &mut cur, true);
                    }
                }
                '(' => {
                    self.pos += 1;
                    end_command(st, &mut cur, false);
                    paren += 1;
                }
                ')' => {
                    self.pos += 1;
                    end_command(st, &mut cur, false);
                    if paren > 0 {
                        paren -= 1;
                    } else if closer == Some(')') {
                        self.read_heredoc_bodies(st);
                        return true;
                    }
                }
                '<' | '>' => self.read_redirect(st, &mut cur),
                _ => {
                    let words = self.read_word(st);
                    let is_fd = words.len() == 1
                        && !words[0].quoted
                        && !words[0].text.is_empty()
                        && words[0].text.chars().all(|d| d.is_ascii_digit())
                        && matches!(self.peek(), Some('<') | Some('>'));
                    if !is_fd {
                        cur.words.extend(words);
                    }
                }
            }
            if self.pos == before {
                self.pos += 1;
            }
        }
        end_command(st, &mut cur, false);
        self.read_heredoc_bodies(st);
        if closer.is_some() {
            st.ok = false;
            return false;
        }
        true
    }

    /// Read heredoc bodies that were announced on the line that just ended.
    fn read_heredoc_bodies(&mut self, st: &mut State) {
        let pending = std::mem::take(&mut st.pending);
        for p in pending {
            let mut body = String::new();
            loop {
                if self.pos >= self.chars.len() {
                    break;
                }
                let start = self.pos;
                while self.pos < self.chars.len() && self.chars[self.pos] != '\n' {
                    self.pos += 1;
                }
                let line: String = self.chars[start..self.pos].iter().collect();
                if self.pos < self.chars.len() {
                    self.pos += 1; // the newline
                }
                let cmp = line.trim_end_matches('\r');
                let cmp = if p.strip_tabs { cmp.trim_start_matches('\t') } else { cmp };
                if cmp == p.delim {
                    break;
                }
                body.push_str(&line);
                body.push('\n');
            }
            if !p.quoted {
                self.extract_expansions(st, &body);
            }
            st.bodies[p.slot] = body;
        }
    }

    /// Find and parse `$(…)` / backtick substitutions inside plain text (heredoc bodies, `${…}`).
    fn extract_expansions(&mut self, st: &mut State, text: &str) {
        let mut p = Parser::new(text);
        st.subst_depth += 1;
        while let Some(c) = p.peek() {
            match c {
                '\\' => p.pos += 2,
                '$' if p.peek_at(1) == Some('(') => {
                    p.pos += 2;
                    p.parse_list(st, Some(')'));
                }
                '`' => {
                    p.pos += 1;
                    if let Some(inner) = p.take_backtick() {
                        let mut sub = Parser::new(&inner);
                        sub.parse_list(st, None);
                    } else {
                        st.ok = false;
                    }
                }
                _ => p.pos += 1,
            }
        }
        st.subst_depth -= 1;
    }

    /// After an opening backtick: the text up to the closing one, with `\`` `\\` `\$` unescaped.
    fn take_backtick(&mut self) -> Option<String> {
        let mut out = String::new();
        while let Some(c) = self.peek() {
            self.pos += 1;
            match c {
                '`' => return Some(out),
                '\\' => match self.peek() {
                    Some(n @ ('`' | '\\' | '$')) => {
                        self.pos += 1;
                        out.push(n);
                    }
                    _ => out.push('\\'),
                },
                other => out.push(other),
            }
        }
        None
    }

    fn read_redirect(&mut self, st: &mut State, cur: &mut Command) {
        let c = self.peek().unwrap_or('>');
        self.pos += 1;
        let op: &'static str = if c == '>' {
            match self.peek() {
                Some('>') => {
                    self.pos += 1;
                    ">>"
                }
                Some('|') => {
                    self.pos += 1;
                    ">|"
                }
                Some('&') => {
                    self.pos += 1;
                    ">&"
                }
                Some('(') => return self.process_substitution(st, cur),
                _ => ">",
            }
        } else {
            match self.peek() {
                Some('<') => {
                    self.pos += 1;
                    match self.peek() {
                        Some('<') => {
                            self.pos += 1;
                            "<<<"
                        }
                        Some('-') => {
                            self.pos += 1;
                            "<<-"
                        }
                        _ => "<<",
                    }
                }
                Some('&') => {
                    self.pos += 1;
                    "<&"
                }
                Some('>') => {
                    self.pos += 1;
                    "<>"
                }
                Some('(') => return self.process_substitution(st, cur),
                _ => "<",
            }
        };
        self.finish_redirect(st, cur, op);
    }

    fn process_substitution(&mut self, st: &mut State, cur: &mut Command) {
        self.pos += 1; // '('
        st.subst_depth += 1;
        let before = st.commands.len();
        let closed = self.parse_list(st, Some(')'));
        st.subst_depth -= 1;
        if !closed {
            st.ok = false;
        }
        let mut w = Word { text: "/dev/fd/63".to_string(), dynamic: true, ..Word::default() };
        w.remote_subst = commands_fetch_from_network(&st.commands[before..]);
        cur.words.push(w);
    }

    /// Read the target word of a redirection whose operator has been consumed.
    fn finish_redirect(&mut self, st: &mut State, cur: &mut Command, op: &'static str) {
        while matches!(self.peek(), Some(' ') | Some('\t')) {
            self.pos += 1;
        }
        let mut words = self.read_word(st);
        if words.is_empty() {
            return;
        }
        let target = words.remove(0);
        match op {
            "<<" | "<<-" => {
                let slot = st.bodies.len();
                st.bodies.push(String::new());
                st.pending.push(Pending {
                    slot,
                    delim: target.text.clone(),
                    strip_tabs: op == "<<-",
                    quoted: target.quoted,
                });
                cur.heredocs.push(slot);
            }
            "<<<" => cur.here_strings.push(target),
            ">&" | "<&" => {
                let fd_like = target.text == "-" || target.text.chars().all(|d| d.is_ascii_digit());
                if !fd_like {
                    cur.redirects.push(Redirect { op: ">", target });
                }
            }
            ">" => cur.redirects.push(Redirect { op: ">", target }),
            ">>" => cur.redirects.push(Redirect { op: ">>", target }),
            ">|" => cur.redirects.push(Redirect { op: ">|", target }),
            "<>" => cur.redirects.push(Redirect { op: "<>", target }),
            _ => cur.redirects.push(Redirect { op: "<", target }),
        }
    }

    /// Read one shell word (brace expansion may turn it into several).
    fn read_word(&mut self, st: &mut State) -> Vec<Word> {
        let mut wb = WordBuilder::default();
        let start = self.pos;
        while let Some(c) = self.peek() {
            match c {
                ' ' | '\t' | '\n' | '\r' | ';' | '&' | '|' | '(' | ')' | '<' | '>' => break,
                '\\' => {
                    self.pos += 1;
                    match self.peek() {
                        Some('\n') => self.pos += 1,
                        Some(ch) => {
                            self.pos += 1;
                            wb.push(ch, true);
                            wb.quoted = true;
                        }
                        None => wb.push('\\', true),
                    }
                }
                '\'' => {
                    self.pos += 1;
                    wb.quoted = true;
                    loop {
                        match self.peek() {
                            Some('\'') => {
                                self.pos += 1;
                                break;
                            }
                            Some(ch) => {
                                self.pos += 1;
                                wb.push(ch, true);
                            }
                            None => {
                                st.ok = false;
                                break;
                            }
                        }
                    }
                }
                '"' => {
                    self.pos += 1;
                    wb.quoted = true;
                    self.read_double(st, &mut wb);
                }
                '$' => self.read_dollar(st, &mut wb, false),
                '`' => {
                    self.pos += 1;
                    self.read_backtick(st, &mut wb);
                }
                '*' | '?' | '[' => {
                    wb.glob = true;
                    wb.push(c, false);
                    self.pos += 1;
                }
                _ => {
                    wb.push(c, false);
                    self.pos += 1;
                }
            }
        }
        if self.pos == start {
            self.pos += 1;
        }
        wb.finish()
    }

    fn read_backtick(&mut self, st: &mut State, wb: &mut WordBuilder) {
        match self.take_backtick() {
            Some(inner) => {
                st.subst_depth += 1;
                let before = st.commands.len();
                let mut sub = Parser::new(&inner);
                sub.parse_list(st, None);
                st.subst_depth -= 1;
                if commands_fetch_from_network(&st.commands[before..]) {
                    wb.remote = true;
                }
                wb.dynamic = true;
                wb.push('`', true);
                wb.push_str(&inner, true);
                wb.push('`', true);
            }
            None => st.ok = false,
        }
    }

    fn read_double(&mut self, st: &mut State, wb: &mut WordBuilder) {
        loop {
            match self.peek() {
                None => {
                    st.ok = false;
                    break;
                }
                Some('"') => {
                    self.pos += 1;
                    break;
                }
                Some('\\') => match self.peek_at(1) {
                    Some(ch @ ('"' | '\\' | '$' | '`')) => {
                        self.pos += 2;
                        wb.push(ch, true);
                    }
                    Some('\n') => self.pos += 2,
                    _ => {
                        self.pos += 1;
                        wb.push('\\', true);
                    }
                },
                Some('$') => self.read_dollar(st, wb, true),
                Some('`') => {
                    self.pos += 1;
                    self.read_backtick(st, wb);
                }
                Some(ch) => {
                    self.pos += 1;
                    wb.push(ch, true);
                }
            }
        }
    }

    /// Handle a `$` at the current position (variables, `$(…)`, `${…}`, `$((…))`, `$'…'`).
    fn read_dollar(&mut self, st: &mut State, wb: &mut WordBuilder, in_dq: bool) {
        match self.peek_at(1) {
            Some('(') => {
                if self.peek_at(2) == Some('(') {
                    self.pos += 3;
                    let inner = self.take_arithmetic(st);
                    self.extract_expansions(st, &inner);
                    wb.dynamic = true;
                    wb.push_str("$((", true);
                    wb.push_str(&inner, true);
                    wb.push_str("))", true);
                } else {
                    self.pos += 2;
                    st.subst_depth += 1;
                    let before = st.commands.len();
                    let closed = self.parse_list(st, Some(')'));
                    st.subst_depth -= 1;
                    if !closed {
                        st.ok = false;
                    }
                    if commands_fetch_from_network(&st.commands[before..]) {
                        wb.remote = true;
                    }
                    wb.dynamic = true;
                    wb.push_str("$(…)", true);
                }
            }
            Some('{') => {
                self.pos += 2;
                let inner = self.take_braced(st);
                self.extract_expansions(st, &inner);
                wb.dynamic = true;
                wb.push_str("${", true);
                wb.push_str(&inner, true);
                wb.push('}', true);
            }
            Some('\'') if !in_dq => {
                self.pos += 2;
                let decoded = self.take_ansi_c(st);
                wb.quoted = true;
                wb.push_str(&decoded, true);
            }
            Some('"') if !in_dq => {
                self.pos += 2;
                wb.quoted = true;
                self.read_double(st, wb);
            }
            Some(ch) if ch.is_ascii_alphabetic() || ch == '_' => {
                self.pos += 1;
                wb.push('$', true);
                while let Some(n) = self.peek() {
                    if n.is_ascii_alphanumeric() || n == '_' {
                        wb.push(n, true);
                        self.pos += 1;
                    } else {
                        break;
                    }
                }
                wb.dynamic = true;
            }
            Some(ch) if ch.is_ascii_digit() || matches!(ch, '@' | '*' | '#' | '?' | '$' | '!' | '-') => {
                self.pos += 2;
                wb.push('$', true);
                wb.push(ch, true);
                wb.dynamic = true;
            }
            _ => {
                self.pos += 1;
                wb.push('$', in_dq);
            }
        }
    }

    /// After `$((`: the arithmetic text up to the matching `))`.
    fn take_arithmetic(&mut self, st: &mut State) -> String {
        let mut depth = 2usize;
        let mut out = String::new();
        while let Some(c) = self.peek() {
            self.pos += 1;
            match c {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        out.pop(); // the first ')' of "))"
                        return out;
                    }
                }
                _ => {}
            }
            out.push(c);
        }
        st.ok = false;
        out
    }

    /// After `${`: the text up to the matching `}`.
    fn take_braced(&mut self, st: &mut State) -> String {
        let mut depth = 1usize;
        let mut out = String::new();
        while let Some(c) = self.peek() {
            self.pos += 1;
            match c {
                '\\' => {
                    out.push(c);
                    if let Some(n) = self.peek() {
                        out.push(n);
                        self.pos += 1;
                    }
                    continue;
                }
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        return out;
                    }
                }
                _ => {}
            }
            out.push(c);
        }
        st.ok = false;
        out
    }

    /// After `$'`: decode an ANSI-C quoted string up to the closing quote.
    fn take_ansi_c(&mut self, st: &mut State) -> String {
        let mut out = String::new();
        loop {
            let Some(c) = self.peek() else {
                st.ok = false;
                return out;
            };
            self.pos += 1;
            match c {
                '\'' => return out,
                '\\' => {
                    let Some(n) = self.peek() else {
                        out.push('\\');
                        continue;
                    };
                    self.pos += 1;
                    match n {
                        'n' => out.push('\n'),
                        't' => out.push('\t'),
                        'r' => out.push('\r'),
                        'a' => out.push('\u{7}'),
                        'b' => out.push('\u{8}'),
                        'e' | 'E' => out.push('\u{1b}'),
                        'f' => out.push('\u{c}'),
                        'v' => out.push('\u{b}'),
                        '\\' | '\'' | '"' | '?' => out.push(n),
                        'x' => out.push_str(&self.take_numeric(16, 2)),
                        'u' => out.push_str(&self.take_numeric(16, 4)),
                        'U' => out.push_str(&self.take_numeric(16, 8)),
                        '0'..='7' => {
                            self.pos -= 1;
                            out.push_str(&self.take_numeric(8, 3));
                        }
                        other => {
                            out.push('\\');
                            out.push(other);
                        }
                    }
                }
                other => out.push(other),
            }
        }
    }

    fn take_numeric(&mut self, radix: u32, max_digits: usize) -> String {
        let mut value: u32 = 0;
        let mut n = 0;
        while n < max_digits {
            match self.peek().and_then(|c| c.to_digit(radix)) {
                Some(d) => {
                    value = value.saturating_mul(radix).saturating_add(d);
                    self.pos += 1;
                    n += 1;
                }
                None => break,
            }
        }
        if n == 0 {
            return String::new();
        }
        char::from_u32(value).map(|c| c.to_string()).unwrap_or_default()
    }
}

/// Close the command being built: strip control-flow keywords and leading assignments, drop empty
/// commands, and start the next one.
fn end_command(st: &mut State, cur: &mut Command, pipe_out: bool) {
    finalize(cur);
    let mut done = std::mem::take(cur);
    done.piped_to_next = pipe_out;
    let empty = done.words.is_empty()
        && done.redirects.is_empty()
        && done.assignments.is_empty()
        && done.heredocs.is_empty()
        && done.here_strings.is_empty();
    if !empty {
        st.commands.push(done);
    }
    cur.piped_from_prev = pipe_out;
    cur.in_subst = st.subst_depth > 0;
}

const RESERVED: &[&str] = &["if", "then", "else", "elif", "fi", "do", "done", "while", "until", "{", "}", "!", "esac", "coproc"];

fn finalize(cmd: &mut Command) {
    while let Some(first) = cmd.words.first() {
        let t = first.text.as_str();
        if matches!(t, "for" | "select" | "case") {
            // `for x in a b`, `case $x in pattern` introduce no command of their own.
            cmd.words.clear();
            break;
        }
        if t == "function" {
            cmd.words.remove(0);
            if !cmd.words.is_empty() {
                cmd.words.remove(0);
            }
            continue;
        }
        if RESERVED.contains(&t) {
            cmd.words.remove(0);
            continue;
        }
        if let Some((name, value)) = split_assignment(first) {
            cmd.words.remove(0);
            cmd.assignments.push((name, value));
            continue;
        }
        break;
    }
}

/// `NAME=value` (with a valid shell identifier) as an assignment.
pub(super) fn split_assignment(w: &Word) -> Option<(String, Word)> {
    let (name, value) = w.text.split_once('=')?;
    let mut chars = name.chars();
    let first = chars.next()?;
    if !(first.is_ascii_alphabetic() || first == '_') || !chars.all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return None;
    }
    Some((name.to_string(), Word { text: value.to_string(), ..w.clone() }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(src: &str) -> Vec<Vec<String>> {
        parse(src)
            .commands
            .iter()
            .map(|c| c.words.iter().map(|w| w.text.clone()).collect())
            .collect()
    }

    #[test]
    fn splits_operators_and_quotes() {
        assert_eq!(texts("ls -la; echo 'a b' && cat \"x y\" | wc"), vec![
            vec!["ls", "-la"],
            vec!["echo", "a b"],
            vec!["cat", "x y"],
            vec!["wc"]
        ]);
        let p = parse("a | b");
        assert!(p.commands[0].piped_to_next && p.commands[1].piped_from_prev);
    }

    #[test]
    fn substitutions_become_commands() {
        let t = texts("echo $(git clean -fdx) `rm -rf ~`");
        assert!(t.contains(&vec!["git".into(), "clean".into(), "-fdx".into()]));
        assert!(t.contains(&vec!["rm".into(), "-rf".into(), "~".into()]));
        let t = texts("echo \"x $(rm -rf ~)\"");
        assert!(t.contains(&vec!["rm".into(), "-rf".into(), "~".into()]));
        let t = texts("echo ${x:-$(rm -rf ~)}");
        assert!(t.contains(&vec!["rm".into(), "-rf".into(), "~".into()]));
    }

    #[test]
    fn quote_tricks_are_removed() {
        assert_eq!(texts("r\"\"m -rf x"), vec![vec!["rm", "-rf", "x"]]);
        assert_eq!(texts("\\rm -rf x"), vec![vec!["rm", "-rf", "x"]]);
        assert_eq!(texts("$'\\x72m' -rf x"), vec![vec!["rm", "-rf", "x"]]);
        assert_eq!(texts("{rm,-rf,/}"), vec![vec!["rm", "-rf", "/"]]);
        assert_eq!(texts("echo '{a,b}'"), vec![vec!["echo", "{a,b}"]]);
    }

    #[test]
    fn keywords_and_assignments_are_stripped() {
        assert_eq!(texts("if true; then rm -rf x; fi"), vec![vec!["true"], vec!["rm", "-rf", "x"]]);
        assert_eq!(texts("for f in a b; do rm $f; done"), vec![vec!["rm", "$f"]]);
        let p = parse("FOO=1 BAR=\"x y\" cmd arg");
        assert_eq!(p.commands[0].assignments.len(), 2);
        assert_eq!(p.commands[0].words[0].text, "cmd");
    }

    #[test]
    fn heredocs_and_redirects() {
        let p = parse("cat <<EOF > out.txt\nhello $(rm -rf ~)\nEOF\nls");
        assert_eq!(p.commands.iter().filter(|c| c.words.first().map(|w| w.text.as_str()) == Some("rm")).count(), 1);
        assert!(p.commands.iter().any(|c| c.redirects.iter().any(|r| r.target.text == "out.txt")));
        assert!(p.bodies[0].contains("hello"));
        // A quoted delimiter means no expansion.
        let p = parse("cat <<'EOF'\n$(rm -rf ~)\nEOF\n");
        assert!(!p.commands.iter().any(|c| c.words.first().map(|w| w.text.as_str()) == Some("rm")));
        // fd duplication is not a file.
        let p = parse("cmd 2>&1 >/dev/null");
        assert_eq!(p.commands[0].redirects.len(), 1);
    }

    #[test]
    fn malformed_input_is_reported() {
        assert!(!parse("echo 'oops").ok);
        assert!(!parse("echo \"oops").ok);
        assert!(!parse("echo $(oops").ok);
        assert!(parse("echo fine").ok);
    }

    #[test]
    fn comments_only_start_at_word_boundaries() {
        assert_eq!(texts("echo a#b # rm -rf ~"), vec![vec!["echo", "a#b"]]);
    }
}
