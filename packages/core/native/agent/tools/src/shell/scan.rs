//! Finds the simple commands a Bash, Zsh or POSIX script can run, for permission checks. A port of
//! `packages/core/src/shell/scan.ts`; keep the two in sync. A script this cannot follow is opaque,
//! which describes a parsing limitation, not a decision.
use super::pattern::{found, matched, space, trim};

pub type Opaque = &'static str;
const STRUCTURE: Opaque = "invalid-structure";
const COMPOUND: Opaque = "compound-command";
const EXECUTION: Opaque = "dynamic-execution";
const SUBSTITUTION: Opaque = "command-substitution";
const REDIRECT: Opaque = "invalid-redirect";
const QUOTE: Opaque = "unterminated-quote";
const HEREDOC: Opaque = "heredoc";
const ESCAPE: Opaque = "unsupported-escape";

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Command {
    pub resource: String,
    pub words: Vec<String>,
    pub raw: Vec<String>,
    pub declaration: bool,
    /// Words before the first redirect when redirects appear between arguments.
    pub redirect_words: Option<usize>,
    /// Prefix end in `resource` for redirects without a command, or on a group.
    pub redirect_prefix: Option<usize>,
}

/// Bash and Zsh name those shells. Posix covers any other one and stays sound for all of them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Dialect {
    Bash,
    Zsh,
    Posix,
}

const REDIRECTS: &[&str] = &[
    "&>>", "&>", "<<<", "<<-", "<<", "<>", "<&", ">&", ">|", ">>", ">", "<",
];
const BASH_LIST: &[&str] = &["&&", "||", "|&"];
const ZSH_LIST: &[&str] = &["&&", "||", "|&", "&!", "&|"];
const BASH_CASE: &[&str] = &[";;&", ";;", ";&", ";|", "&&", "||", "|&"];
const ZSH_CASE: &[&str] = &[";;&", ";;", ";&", ";|", "&&", "||", "|&", "&!", "&|"];
/// Builtins that bind their operands to variables or evaluate them as variable names.
const BINDING: &[&str] = &[
    "declare",
    "typeset",
    "local",
    "export",
    "readonly",
    "private",
    "unset",
    "read",
    "getln",
    "vared",
    "getopts",
    "mapfile",
    "readarray",
    "compgen",
    "zparseopts",
    "zregexparse",
    "zformat",
    "zstyle",
    "zstat",
    "stat",
];
const COMPARISONS: &[&str] = &["-eq", "-ne", "-lt", "-le", "-gt", "-ge"];
const ASSIGNING: &[&str] = &["declare", "typeset", "export", "readonly", "local"];
const DECLARATIONS: &[&str] = &[
    "declare", "typeset", "export", "readonly", "local", "unset", "unsetenv",
];
const PRECOMMANDS: &[&str] = &["builtin", "command", "time", "coproc", "!"];
const ZSH_PRECOMMANDS: &[&str] = &["noglob", "nocorrect", "exec", "-"];
const ZSH_ARITHMETIC: &[&str] = &[
    "integer", "float", "exit", "return", "shift", "break", "continue", "bye", "logout",
];
const NOT_FUNCTIONS: &[&str] = &[
    "if", "for", "select", "case", "then", "elif", "else", "fi", "do", "done", "in", "esac",
];
const MAX_INPUT: usize = 64 * 1024;
const MAX_DEPTH: usize = 32;

const TOKEN: &str = r"\A([A-Za-z_][A-Za-z0-9_]*)(?:\\\n)*(?:[ \t\n;|&()<>]|\z)";
const BRACE_CLOSE: &str = r"\A(?:\\\n)*(?:[ \t\n;&|()<>]|\z)";
const SPACE_NEXT: &str = r"\A(?:\\\n)*[ \t\n]";
const NEGATION: &str = r"\A(?:\\\n)*[ \t\n(]";
// Ahead of a coproc or time prefix: optional negations, then a compound command.
macro_rules! compound {
    ($head:literal) => {
        concat!(
            r"\A(",
            $head,
            r")(?:!(?:[ \t]|\\\n)*)*(?:[{(]|\[\[(?:\\\n)*[ \t\n]|(?:if|while|until|for|select|case|repeat)(?-u:\b))"
        )
    };
}
const COPROC: &str = compound!(
    r"coproc(?:[ \t]|\\\n)+(?:--(?:[ \t]|\\\n)+)?(?:[A-Za-z_][A-Za-z0-9_]*(?:[ \t]|\\\n)+)?"
);
const TIME: &str = compound!(r"time(?:[ \t]|\\\n)+(?:-p(?:[ \t]|\\\n)+)?(?:--(?:[ \t]|\\\n)+)?");
// [function] name [()] then blanks, continuations, and comments before the body.
const FUNCTION_HEAD: &str = r"\A(function[ \t](?:[ \t]|\\\n)*)?([A-Za-z_][A-Za-z0-9_.:+@%-]*)?(?:[ \t]|\\\n)*(\([ \t]*\))?((?:[ \t\n]|\\\n|#[^\n]*\n)*)";
const FUNCTION_BODY: &str = r"\A(?:[{(]|\[\[(?:\\\n)*[ \t\n]|(?:if|while|until|for|select|case|repeat)(?:\\\n)*(?:[ \t\n(]|\z))";
const DO_NEXT: &str =
    r"\A(?:[ \t\n;]|\\\n|#[^\n]*(?:\n|\z))*(?:do(?:\\\n)*(?:[ \t\n;{(]|\z)|\{(?:\\\n)*[ \t\n])";
const NOFORK: &str = r"\A\$\{(?:\\\n)*(?:[ \t\n]|\|)";
const ZSH_GLOB_MODIFIER: &str = r"\A(?:[\^=~#+]|\\\n)*~";
// Trailing Zsh glob qualifiers without code execution (e, +cmd), delimiters (f, u, g, P), modifiers
// (:), or math expressions.
const ZSH_QUALIFIER: &str = r"\A(\((?:[/F.@=*rwxAIERWsStUG^MTNDn-]|[oO][nLlamcdN]|[amc][Mwhmsd]?[-+]?[0-9]+|L[kKmMpPgGtT]?[-+]?[0-9]+|[lY][-+]?[0-9]+|\[[-+]?[0-9]+(?:,[-+]?[0-9]+)?\]|,)+\))(?:\\\n)*(?:[ \t\n;&|<>)]|\z)";
const ZSH_SUBSCRIPT: &str =
    r"\A\$(?:[\^=+~#]|\\\n)*(?:[A-Za-z_](?:[A-Za-z0-9_]|\\\n)*|[@*#?$!0-9-])(?:\\\n)*\[";
const CONTINUATION: &str = r"\A(?:\\\n)*";
const PARAMETER_PREFIX: &str = r"\A(?:\\\n)*(?:\([^)]*\))?(?:[!#^=+~]|\\\n)*";
const PARAMETER_NAME: &str =
    r"\A(?:[A-Za-z_](?:[A-Za-z0-9_]|\\\n)*|[0-9](?:[0-9]|\\\n)*|[@*#?$!-])(?:\\\n)*";
const PARAMETER_PROMPT: &str = r"\A@(?:\\\n)*[EP](?:\\\n)*\}";
const EXPANSION: &str = r"\$(?:\\[^\r\x{2028}\x{2029}])*[({]|`";
const ESCAPES: &str = r"\\(?:x[0-9a-fA-F]{1,2}|[0-7]{1,3}|u[0-9a-fA-F]{1,4}|U[0-9a-fA-F]{1,8})";

type Id = usize;

/// Shared across one scan: the work budget, the commands, and whether a bound expansion reaches a
/// variable sink.
struct Context {
    remaining: i64,
    dialect: Dialect,
    commands: Vec<Command>,
    bound_dollar: bool,
    bound_open: bool,
    bound_bracket: bool,
    sink_bracket: bool,
    variable_sink: bool,
    eval_sink: bool,
}

impl Context {
    fn tick(&mut self) -> Result<(), Opaque> {
        self.remaining -= 1;
        if self.remaining < 0 {
            Err(STRUCTURE)
        } else {
            Ok(())
        }
    }
}

struct Heredoc {
    delimiter: String,
    dash: Option<String>,
    quoted: bool,
    tabs: bool,
    /// Just past the delimiter word.
    end: usize,
    binding: bool,
    owned: bool,
    owner: Option<(Id, usize)>,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    If,
    While,
    Until,
    For,
    Case,
    Repeat,
}

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    Header,
    Condition,
    Pattern,
    Body,
    Do,
}

struct Structure {
    kind: Kind,
    phase: Phase,
    count: usize,
    saw_else: bool,
    saw_in: bool,
    pattern_started: bool,
    parenthesized: bool,
}

/// A word's cooked text, the literal text it decodes to apart from its expansions, and the literal
/// text of its command substitutions' words, which stands in for their output.
#[derive(Clone, Default)]
struct Text {
    word: String,
    literal: String,
    output: String,
}

impl Text {
    fn push(&mut self, value: &str) {
        self.word.push_str(value);
        self.literal.push_str(value);
    }
}

/// Arithmetic text, a builtin operand that names or binds a variable now, or a value bound for later.
#[derive(Clone, Copy, PartialEq)]
enum Evaluation {
    Arithmetic,
    Binding,
    Deferred,
}

#[derive(Clone, Copy, PartialEq)]
enum Close {
    End,
    Paren,
    Brace,
    Nofork,
}

/// Word text is unquoted. Quoted text follows double-quote rules. Arithmetic text, including
/// subscripts, expands like double-quoted text while a backslash still escapes any character.
#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Word,
    Quoted,
    Arithmetic,
}

struct Span {
    open: Option<u8>,
    close: Option<u8>,
    reject: &'static [u8],
    mode: Mode,
}

const fn within(open: u8, close: u8, reject: &'static [u8], mode: Mode) -> Span {
    Span {
        open: Some(open),
        close: Some(close),
        reject,
        mode,
    }
}
const fn until(close: u8, reject: &'static [u8], mode: Mode) -> Span {
    Span {
        open: None,
        close: Some(close),
        reject,
        mode,
    }
}

const DOUBLE: Span = until(b'"', b"", Mode::Quoted);
const BODY: Span = Span {
    open: None,
    close: None,
    reject: b"",
    mode: Mode::Quoted,
};
// Bash rereads `((...))` it cannot parse as arithmetic, such as text with a comment, as nested subshells.
const ARITHMETIC: Span = within(b'(', b')', b";#}", Mode::Arithmetic);
const FOR_ARITHMETIC: Span = within(b'(', b')', b"#}", Mode::Arithmetic);
const BRACKET_ARITHMETIC: Span = until(b']', b";|&<>()[\n'\"\\#", Mode::Arithmetic);
const SUBSCRIPT: Span = within(b'[', b']', b"\"}", Mode::Arithmetic);
const QUOTED_SUBSCRIPT: Span = within(b'[', b']', b"\"", Mode::Quoted);
// Dash splits an assignment subscript at blanks and operators, so Bash and Zsh assignments diverge.
const ASSIGNMENT_SUBSCRIPT: Span = within(b'[', b']', b" \t\n\r\x0b\x0c;&|<>()", Mode::Arithmetic);
// Single quotes are literal here in some shells and quoting in others, so reject what either reading
// would parse structurally and scan the contents for expansions.
const ARITHMETIC_QUOTE: Span = until(b'\'', b"()[];\"}", Mode::Quoted);
const ARITHMETIC_DOUBLE: Span = until(b'"', b"()[];}", Mode::Quoted);
const PARAMETER_QUOTE: Span = until(b'\'', b"\"}[]", Mode::Quoted);

/// The commands of a script, in the order the main server reports them.
pub fn scan(input: &str, dialect: Dialect) -> Result<Vec<Command>, Opaque> {
    if input.encode_utf16().count() > MAX_INPUT {
        return Err(STRUCTURE);
    }
    let mut cx = Context {
        remaining: (MAX_INPUT * MAX_DEPTH) as i64,
        dialect,
        commands: Vec::new(),
        bound_dollar: false,
        bound_open: false,
        bound_bracket: false,
        sink_bracket: false,
        variable_sink: false,
        eval_sink: false,
    };
    let (order, _) = list(input, 0, 0, &mut cx, Close::End, None, None)?;
    if cx.bound_dollar
        && cx.bound_open
        && (cx.eval_sink || ((cx.bound_bracket || cx.sink_bracket) && cx.variable_sink))
    {
        return Err(EXECUTION);
    }
    Ok(order
        .into_iter()
        .map(|id| std::mem::take(&mut cx.commands[id]))
        .collect())
}

fn at(input: &str, index: usize) -> Option<u8> {
    input.as_bytes().get(index).copied()
}

/// Whether the byte is one of `set`, or the input ends there.
fn ends(set: &str, byte: Option<u8>) -> bool {
    byte.is_none_or(|byte| set.as_bytes().contains(&byte))
}

fn rest(input: &str, index: usize) -> &str {
    input.get(index..).unwrap_or("")
}

fn span_of(input: &str, start: usize, end: usize) -> &str {
    input.get(start..end).unwrap_or("")
}

fn letter(input: &str, index: usize) -> char {
    rest(input, index).chars().next().unwrap_or('\0')
}

fn find(input: &str, byte: char, from: usize) -> Option<usize> {
    rest(input, from).find(byte).map(|offset| from + offset)
}

/// The end of an anchored match at `index`.
fn sticky(pattern: &'static str, input: &str, index: usize) -> Option<usize> {
    matched(pattern, rest(input, index))
        .map(|found| index + found.get(0).map_or(0, |all| all.end()))
}

/// The end of an anchored match's first group at `index`, for patterns that look further ahead.
fn sticky_group(pattern: &'static str, input: &str, index: usize) -> Option<usize> {
    matched(pattern, rest(input, index))
        .and_then(|found| found.get(1).map(|group| index + group.end()))
}

fn has(list: &[&str], word: Option<&String>) -> bool {
    word.is_some_and(|word| list.contains(&word.as_str()))
}

fn token(input: &str, index: usize) -> Option<&str> {
    sticky_group(TOKEN, input, index).map(|end| &input[index..end])
}

struct State<'a, 'h> {
    input: &'a str,
    commands: Vec<Id>,
    nested: Vec<Id>,
    words: Vec<String>,
    raw: Vec<String>,
    /// Pending heredocs, shared with nested groups: a body starts after the next newline token at any
    /// nesting.
    heredocs: &'h mut Vec<Heredoc>,
    structures: Vec<Structure>,
    text: Text,
    started: bool,
    word_start: usize,
    word_end: usize,
    command_start: Option<usize>,
    redirect_words: Option<usize>,
    redirect_prefix: Option<usize>,
    /// Posix shells such as Dash read `&>` as `&` and `>`, so later words would start another command.
    ampersand_words: Option<usize>,
    command_word: Option<usize>,
    assignment: bool,
    unsafe_head: bool,
    invalid: Option<Opaque>,
    redirect_target: bool,
    dup: bool,
    here_string: bool,
    has_redirect: bool,
    file_redirect: bool,
    compound_end: bool,
    /// A list operator (&&, ||, |, |&) still awaits its right-hand command.
    dangling: bool,
    /// Receives each word's literal text when the list is a command substitution, whose output it
    /// stands in for.
    outer: Option<&'h mut Text>,
}

impl State<'_, '_> {
    fn reject(&mut self, reason: Opaque) {
        self.invalid.get_or_insert(reason);
    }

    fn structure(&self) -> Option<(Kind, Phase)> {
        self.structures.last().map(|last| (last.kind, last.phase))
    }

    fn statement(&mut self) {
        if let Some(last) = self.structures.last_mut() {
            last.count += 1;
        }
    }

    fn in_header(&self) -> bool {
        matches!(
            self.structure(),
            Some((_, Phase::Header | Phase::Pattern | Phase::Do))
        )
    }

    fn at_start(&self) -> bool {
        self.words.is_empty() && !self.has_redirect && !self.compound_end && !self.in_header()
    }

    fn pending(&self) -> bool {
        self.started || !self.words.is_empty() || self.has_redirect || self.compound_end
    }

    /// Ends the current list; false when an operator still awaits its command.
    fn end(&mut self, cx: &mut Context) -> bool {
        if self.pending() {
            self.finish_command(cx, false, true);
        }
        !self.dangling
    }

    fn close(mut self, cx: &mut Context, end: usize) -> Result<(Vec<Id>, usize), Opaque> {
        if !self.end(cx) {
            return Err(STRUCTURE);
        }
        if let Some(reason) = self.invalid {
            return Err(reason);
        }
        if !self.structures.is_empty() {
            return Err(COMPOUND);
        }
        Ok((self.commands, end))
    }

    /// Index of the word naming the builtin that runs, skipping precommand wrappers and their options.
    fn builtin(&self, cx: &Context) -> Option<usize> {
        let mut name = self.command_word?;
        while has(PRECOMMANDS, self.words.get(name))
            || (cx.dialect != Dialect::Bash && has(ZSH_PRECOMMANDS, self.words.get(name)))
        {
            let precommand = &self.words[name];
            name += 1;
            while precommand != "-"
                && self
                    .words
                    .get(name)
                    .is_some_and(|word| word.starts_with('-'))
            {
                if precommand == "exec" && found(r"\A-[cl]*a\z", &self.words[name]) {
                    name += 1;
                }
                name += 1;
            }
        }
        Some(name)
    }

    /// How the shell evaluates the current word's literal text: as arithmetic, or as a value it binds
    /// to a variable that a later $((name)) may evaluate.
    fn evaluation(&self, cx: &Context) -> Option<Evaluation> {
        use Evaluation::{Arithmetic, Binding, Deferred};
        if self.redirect_target {
            return self.here_string.then_some(Deferred);
        }
        if let Some(last) = self.structures.last() {
            if last.kind == Kind::Repeat && last.phase == Phase::Header {
                return Some(Arithmetic);
            }
            if last.kind == Kind::For && last.phase == Phase::Header && last.saw_in {
                return Some(Deferred);
            }
        }
        let Some(name) = self.builtin(cx) else {
            return self.assignment.then_some(Deferred);
        };
        let command = self.words.get(name)?.as_str();
        let options = &self.words[name + 1..];
        let zsh = cx.dialect != Dialect::Bash;
        let word = &self.text.word;
        let last = self.words.last().map(String::as_str);
        if command == "let" || (zsh && ZSH_ARITHMETIC.contains(&command)) {
            return Some(Arithmetic);
        }
        if command == "set" {
            let array = options
                .iter()
                .any(|word| found(r"\A[-+][A-Za-z0-9]*A", word));
            return Some(if array { Binding } else { Deferred });
        }
        if BINDING.contains(&command) {
            if options
                .iter()
                .any(|word| word.starts_with('-') && word.contains(['E', 'F', 'i', 'n']))
            {
                return Some(Arithmetic);
            }
            // A plain `name=value` declaration without options binds a scalar unless Bash re-parses an
            // existing array.
            if self.assignment
                && ASSIGNING.contains(&command)
                && options.iter().all(|word| !word.starts_with('-'))
                && (command == "export"
                    || command == "readonly"
                    || cx.dialect == Dialect::Zsh
                    || !found(r"\+?=(?:\(|[$`])", word))
            {
                return Some(Deferred);
            }
            return Some(Binding);
        }
        if command == "printf" || command == "print" {
            let flag = if command == "print" {
                r"\A-[A-Za-z]*v"
            } else {
                r"\A-v"
            };
            let binds = options.iter().chain([word]).any(|word| found(flag, word));
            return binds.then_some(Binding);
        }
        if command == "wait" {
            let binds =
                found(r"\A-[nf]*p", word) || last.is_some_and(|word| found(r"\A-[nf]*p\z", word));
            return binds.then_some(Binding);
        }
        if command == "test" || command == "[" {
            if last == Some("-v") {
                return Some(Binding);
            }
            if zsh && last == Some("-t") {
                return Some(Arithmetic);
            }
        }
        None
    }

    fn finish_word(&mut self, cx: &mut Context) {
        if !self.started {
            return;
        }
        if self.text.word.contains("PS4") {
            cx.eval_sink = true;
        }
        let evaluation = self.evaluation(cx);
        if cx.dialect != Dialect::Bash
            && (self.text.word.contains("NULLCMD")
                || ((self.assignment || evaluation == Some(Evaluation::Binding))
                    && found(
                        r"\A(?:-[A-Za-z]*v)?(?:(?:dis_)?(?:functions|[gs]?aliases)|options|commands)(?:\+?=|\[|\z)",
                        &self.text.word,
                    )))
        {
            self.reject(EXECUTION);
        }
        if let Some(evaluation) = evaluation
            && evaluates(&self.text, evaluation, cx)
        {
            self.reject(EXECUTION);
        }
        if self.text.word != self.text.literal
            && let Some(name) = self.builtin(cx)
            && has(&["declare", "typeset", "local"], self.words.get(name))
        {
            cx.eval_sink = true;
        }
        if let Some(outer) = self.outer.as_deref_mut() {
            for part in [&self.text.literal, &self.text.output] {
                outer.output.push(' ');
                outer.output.push_str(part);
            }
        }
        let repeat = self.structure() == Some((Kind::Repeat, Phase::Header));
        let source = span_of(self.input, self.word_start, self.word_end);
        if self.redirect_target {
            if !self.dup || !found(r"\A(?:[0-9]+-?|-)\z", source) {
                self.file_redirect = true;
            }
            self.redirect_prefix.get_or_insert(self.word_end);
        } else if repeat {
            if let Some(last) = self.structures.last_mut() {
                last.phase = Phase::Do;
            }
        } else {
            if !self.assignment && self.command_word.is_none() {
                self.command_word = Some(self.words.len());
            }
            self.command_start.get_or_insert(self.word_start);
            // Unquoted trailing continuations are ignored syntax, not part of the raw token.
            self.raw.push(source.to_owned());
            self.words.push(std::mem::take(&mut self.text.word));
        }
        self.redirect_target = false;
        self.dup = false;
        self.here_string = false;
        self.text = Text::default();
        self.started = false;
        self.assignment = false;
        self.unsafe_head = false;
    }

    fn finish_command(&mut self, cx: &mut Context, boundary: bool, newline: bool) {
        const BLANK: [char; 3] = [' ', '\t', '\n'];
        self.finish_word(cx);
        if self.redirect_target {
            self.reject(REDIRECT);
        }
        self.redirect_target = false;
        if self.compound_end && !self.words.is_empty() {
            self.reject(STRUCTURE);
        }
        let header = self.in_header();
        if self
            .command_word
            .is_some_and(|name| self.words[name].is_empty())
        {
            self.reject(STRUCTURE);
        }
        let mut owner = None;
        if let Some(name) = self.command_word
            && !header
        {
            let start = self.command_start.unwrap_or(0);
            let resource = span_of(self.input, start, self.word_end).trim_matches(BLANK);
            let command = Command {
                resource: resource.to_owned(),
                words: self.words[name..].to_vec(),
                raw: self.raw[name..].to_vec(),
                declaration: name == 0
                    && !self.has_redirect
                    && has(DECLARATIONS, self.raw.first())
                    && resource.starts_with(&self.raw[0]),
                redirect_words: self
                    .redirect_words
                    .filter(|count| *count < self.words.len())
                    .map(|count| count.saturating_sub(name)),
                redirect_prefix: None,
            };
            owner = Some(self.record(cx, command));
            self.check_builtin(cx);
        } else if self.command_word.is_none()
            && !header
            && let Some(start) = self.command_start
            && (self.file_redirect || (self.has_redirect && !self.compound_end))
        {
            let source = span_of(self.input, start, self.word_end);
            let resource = source.trim_start_matches(BLANK);
            let leading = source.len() - resource.len();
            let resource = resource.trim_end_matches(BLANK);
            if !resource.is_empty() {
                let end = self.redirect_prefix.map_or(resource.len(), |end| {
                    end.saturating_sub(start + leading)
                        .min(resource.len())
                        .max(1)
                });
                let prefix = span_of(resource, 0, end).to_owned();
                let command = Command {
                    resource: resource.to_owned(),
                    words: vec![prefix.clone()],
                    raw: vec![prefix],
                    redirect_prefix: Some(end),
                    ..Command::default()
                };
                owner = Some(self.record(cx, command));
            }
        }
        for heredoc in self.heredocs.iter_mut() {
            if let Some(owner) = owner
                && newline
                && !heredoc.owned
            {
                heredoc.owner = Some((owner, self.command_start.unwrap_or(0)));
            }
            heredoc.owned = true;
        }
        if boundary && self.words.is_empty() && !self.has_redirect && !self.compound_end && !header
        {
            self.reject(STRUCTURE);
        }
        if self
            .ampersand_words
            .is_some_and(|limit| self.words.len() > limit)
        {
            self.reject(REDIRECT);
        }
        self.commands.append(&mut self.nested);
        if !header && (!self.words.is_empty() || self.has_redirect) {
            self.statement();
        }
        self.words.clear();
        self.raw.clear();
        self.command_word = None;
        self.command_start = None;
        self.dup = false;
        self.has_redirect = false;
        self.file_redirect = false;
        self.redirect_words = None;
        self.redirect_prefix = None;
        self.ampersand_words = None;
        self.compound_end = false;
        self.dangling = false;
    }

    fn record(&mut self, cx: &mut Context, command: Command) -> Id {
        cx.commands.push(command);
        let id = cx.commands.len() - 1;
        self.commands.push(id);
        id
    }

    /// Builtins that change how the rest of the script reads, or run text as code.
    fn check_builtin(&mut self, cx: &mut Context) {
        let Some(at) = self.builtin(cx) else { return };
        let name = self.words.get(at).map_or("", String::as_str);
        let arguments = self.words.get(at + 1..).unwrap_or(&[]);
        let any = |pattern: &'static str| arguments.iter().any(|word| found(pattern, word));
        if name == "eval" {
            cx.eval_sink = true;
        }
        let zsh_option = |word: &String| {
            let name = matched(r"(?i-u)\A[-+][a-z0-9]*?o", word)
                .and_then(|prefix| prefix.get(0))
                .map_or(word.as_str(), |prefix| &word[prefix.end()..]);
            found(r"\A-[A-Za-z0-9]*m", word)
                || found(
                    r"\A(?:no)?(?:globsubst|kshglob|promptsubst|promptvars|aliases)\z",
                    &name.to_lowercase().replace(['_', '-'], ""),
                )
        };
        let unsafe_builtin = match name {
            "set" if any(r"\A(?:-[A-Za-z0-9]*k|keyword\z)") => true,
            // Dash expands an alias defined earlier in the same script, which can name any command.
            "alias" if arguments.iter().any(|word| word.contains('=')) => true,
            // Zsh options such as globsubst, kshglob, and promptsubst enable evaluation on expansions
            // and print -P.
            "emulate" => cx.dialect != Dialect::Bash,
            "setopt" | "unsetopt" => {
                cx.dialect != Dialect::Bash && arguments.iter().any(zsh_option)
            }
            "set" => {
                cx.dialect != Dialect::Bash
                    && any(r"\A[-+][A-Za-z0-9]*o")
                    && arguments.iter().any(zsh_option)
            }
            // Bash compgen -C and -F execute their argument immediately to generate completions.
            "compgen" => {
                cx.dialect != Dialect::Zsh
                    && arguments
                        .iter()
                        .any(|word| word.starts_with('-') && word.contains(['C', 'F']))
            }
            _ => false,
        };
        let binding = BINDING.contains(&name);
        if unsafe_builtin {
            self.reject(EXECUTION);
        }
        if binding {
            for heredoc in self.heredocs.iter_mut() {
                heredoc.binding = true;
            }
        }
    }

    /// Whether a construct read as one unit holds a newline token that would start pending heredoc
    /// bodies.
    fn crosses_heredoc(&self, start: usize, end: usize) -> bool {
        !self.heredocs.is_empty() && span_of(self.input, start, end).contains('\n')
    }

    /// Reads the pending heredoc bodies after the newline at `index` and returns where they end.
    fn read_heredocs(
        &mut self,
        index: usize,
        depth: usize,
        cx: &mut Context,
    ) -> Result<usize, Opaque> {
        let mut end = index;
        for heredoc in std::mem::take(self.heredocs) {
            let (source, stop) = heredoc_body(self.input, end + 1, &heredoc).ok_or(HEREDOC)?;
            if let Some((owner, start)) = heredoc.owner {
                cx.commands[owner].resource = trim(span_of(self.input, start, stop)).to_owned();
            }
            let mut text = Text::default();
            if heredoc.quoted {
                text.push(source);
            } else {
                span(
                    source,
                    0,
                    depth,
                    cx,
                    &mut self.commands,
                    &BODY,
                    true,
                    Some(&mut text),
                )?;
            }
            if heredoc.binding {
                evaluates(&text, Evaluation::Deferred, cx);
            }
            end = stop;
        }
        Ok(end + 1)
    }

    /// Handles an operator, a redirect or a separator at `index` and returns where to go on.
    fn operator(&mut self, index: usize, depth: usize, cx: &mut Context) -> Result<usize, Opaque> {
        let input = self.input;
        let char = at(input, index).unwrap_or(0);
        let redirect = if b"<>&".contains(&char) {
            operator(input, index, REDIRECTS)?
        } else {
            None
        };
        if let Some(redirect) = redirect {
            if self
                .structure()
                .is_some_and(|(kind, phase)| kind == Kind::Case && phase != Phase::Body)
            {
                return Err(REDIRECT);
            }
            self.has_redirect = true;
            self.command_start.get_or_insert(self.word_start);
            if self.redirect_target {
                self.reject(REDIRECT);
            }
            let descriptor = self.started
                && !self.unsafe_head
                && found(
                    r"\A(?:[0-9]+|\{[A-Za-z_][A-Za-z0-9_]*\})\z",
                    &self.text.word,
                );
            if descriptor {
                self.text = Text::default();
                self.started = false;
            } else {
                self.finish_word(cx);
            }
            if redirect.starts_with('&') && cx.dialect == Dialect::Posix {
                self.ampersand_words.get_or_insert(self.words.len());
            }
            if self.redirect_words.is_none() && self.command_word.is_some() {
                self.redirect_words = Some(self.words.len());
            }
            let after = index + redirect.len();
            if redirect == "<<" || redirect == "<<-" {
                let heredoc = heredoc_delimiter(input, after, redirect == "<<-", cx.dialect)
                    .ok_or(REDIRECT)?;
                self.file_redirect = true;
                let end = heredoc.end;
                self.redirect_prefix
                    .get_or_insert(if ends(" \t", at(input, after)) {
                        after
                    } else {
                        end
                    });
                self.heredocs.push(heredoc);
                self.word_end = end;
                self.redirect_target = false;
                self.dup = false;
                return Ok(end);
            }
            if ends(" \t\n", at(input, after)) {
                self.redirect_prefix.get_or_insert(after);
            }
            self.redirect_target = true;
            self.dup = redirect == "<&" || redirect == ">&";
            self.here_string = redirect == "<<<";
            return Ok(after);
        }
        let structure = self.structure();
        if char == b'|' && structure.is_some_and(|(_, phase)| phase == Phase::Pattern) {
            self.finish_word(cx);
            return Ok(index);
        }
        let case_body = structure == Some((Kind::Case, Phase::Body));
        let operators = match (cx.dialect == Dialect::Zsh, case_body) {
            (true, true) => ZSH_CASE,
            (true, false) => ZSH_LIST,
            (false, true) => BASH_CASE,
            (false, false) => BASH_LIST,
        };
        let single = &input[index..=index];
        let separator = operator(input, index, operators)?.unwrap_or(single);
        if case_body && separator.starts_with(';') && separator.len() > 1 {
            if !self.end(cx) {
                return Err(STRUCTURE);
            }
            if let Some(last) = self.structures.last_mut() {
                last.phase = Phase::Pattern;
                last.pattern_started = false;
            }
            return Ok(index + separator.len());
        }
        if let Some((Kind::Case, phase @ (Phase::Header | Phase::Pattern))) = structure {
            if separator != "\n"
                || (phase == Phase::Pattern && (self.started || !self.words.is_empty()))
            {
                return Err(COMPOUND);
            }
            self.finish_word(cx);
            return self.read_heredocs(index, depth, cx);
        }
        if let Some((Kind::For | Kind::Repeat, phase @ (Phase::Header | Phase::Do))) = structure {
            if separator != ";" && separator != "\n" {
                return Err(COMPOUND);
            }
            let saw_in = self.structures.last().is_some_and(|last| last.saw_in);
            if phase == Phase::Header && !saw_in && !self.started && self.words.is_empty() {
                return Err(COMPOUND);
            }
        }
        if separator == "\n" && !self.pending() {
            return self.read_heredocs(index, depth, cx);
        }
        if separator == ";" && cx.dialect == Dialect::Zsh && !self.pending() && !self.dangling {
            return Ok(index + 1);
        }
        self.finish_command(cx, true, separator == "\n");
        if structure == Some((Kind::For, Phase::Header))
            && let Some(last) = self.structures.last_mut()
        {
            last.phase = Phase::Do;
        }
        self.dangling = !(separator == ";"
            || separator == "\n"
            || (separator.starts_with('&') && separator != "&&"));
        // Reprocess the newline to read pending heredoc bodies.
        if separator == "\n" && !self.heredocs.is_empty() {
            return Ok(index);
        }
        Ok(index + separator.len())
    }

    /// Handles what only a word's first position can start. `None` leaves the character to the caller.
    fn command_start(
        &mut self,
        index: usize,
        depth: usize,
        cx: &mut Context,
    ) -> Result<Option<usize>, Opaque> {
        let input = self.input;
        let char = at(input, index).unwrap_or(0);
        let structure = self.structure();
        if let Some((_, Phase::Pattern)) = structure {
            let started = self
                .structures
                .last()
                .is_some_and(|last| last.pattern_started);
            if !started && self.words.is_empty() && char == b'(' {
                self.set_pattern_started();
                return Ok(Some(index + 1));
            }
            if char == b'|' {
                if self.words.is_empty() {
                    return Err(COMPOUND);
                }
                self.finish_word(cx);
                self.set_pattern_started();
                return Ok(Some(index + 1));
            }
            if char == b')' {
                if self.words.is_empty() {
                    return Err(COMPOUND);
                }
                self.finish_command(cx, false, false);
                if let Some(last) = self.structures.last_mut() {
                    last.phase = Phase::Body;
                    last.count = 0;
                }
                return Ok(Some(index + 1));
            }
        }
        if structure == Some((Kind::For, Phase::Header))
            && char == b'('
            && at(input, index + 1) != Some(b'(')
        {
            let end = array_or_pattern(input, index, depth + 1, cx, &mut self.nested, true)?;
            if self.crosses_heredoc(index, end) {
                return Err(HEREDOC);
            }
            self.finish_command(cx, false, false);
            // Zsh permits a sublist or brace group directly after the value list, without do/done.
            if let Some(last) = self.structures.last_mut() {
                last.phase = Phase::Do;
                last.parenthesized = true;
            }
            if sticky(DO_NEXT, input, end + 1).is_none() {
                self.structures.pop();
            }
            return Ok(Some(end + 1));
        }
        let content = !matches!(char, b'\n' | b'#' | b';');
        if structure == Some((Kind::Repeat, Phase::Do))
            && content
            && token(input, index) != Some("do")
        {
            self.structures.pop();
        }
        if let Some(next) = self.keyword(index, depth, cx)? {
            return Ok(Some(next));
        }
        if self.structure() == Some((Kind::For, Phase::Do))
            && structure == Some((Kind::For, Phase::Do))
            && content
        {
            if char != b'{' || sticky(SPACE_NEXT, input, index + 1).is_none() {
                return Err(COMPOUND);
            }
            self.structures.pop();
        }
        let start = self.at_start();
        if start && char == b'(' {
            let head = function_head(input, index);
            if head > 0 {
                return Ok(Some(index + head));
            }
        }
        if start && char == b'!' && sticky(NEGATION, input, index + 1).is_some() {
            return Ok(Some(index + 1));
        }
        let for_header = structure == Some((Kind::For, Phase::Header));
        let compound = if (start || for_header) && b"([".contains(&char) {
            operator(input, index, &["((", "[["])?
        } else {
            None
        };
        if compound == Some("((") {
            if for_header && !self.words.is_empty() {
                return Err(COMPOUND);
            }
            let rules = if for_header {
                &FOR_ARITHMETIC
            } else {
                &ARITHMETIC
            };
            if let Some(end) = arithmetic(input, index + 2, depth, cx, &mut self.commands, rules)? {
                if self.crosses_heredoc(index, end) {
                    return Err(HEREDOC);
                }
                if for_header {
                    if let Some(last) = self.structures.last_mut() {
                        last.phase = Phase::Do;
                        last.saw_in = true;
                    }
                    return Ok(Some(end + 1));
                }
                if cx.dialect == Dialect::Posix {
                    // Dash reads `((` as two nested subshells, so posix reports both readings.
                    let (inner, close) =
                        list(input, index + 1, depth + 1, cx, Close::Paren, None, None)?;
                    if close != end {
                        return Err(COMPOUND);
                    }
                    let known = self.commands.len();
                    for id in inner {
                        let repeated = self.commands[..known].iter().any(|seen| {
                            let (seen, command) = (&cx.commands[*seen], &cx.commands[id]);
                            seen.resource == command.resource && seen.words == command.words
                        });
                        if !repeated {
                            self.commands.push(id);
                        }
                    }
                }
                self.statement();
                self.compound_end = true;
                return Ok(Some(end + 1));
            }
            if for_header {
                return Err(STRUCTURE);
            }
        }
        if start
            && (char == b'(' || (char == b'{' && sticky(SPACE_NEXT, input, index + 1).is_some()))
        {
            let close = if char == b'{' {
                Close::Brace
            } else {
                Close::Paren
            };
            let (inner, end) = list(
                input,
                index + 1,
                depth + 1,
                cx,
                close,
                Some(&mut *self.heredocs),
                None,
            )?;
            if trim(span_of(input, index + 1, end)).is_empty() {
                return Err(STRUCTURE);
            }
            self.commands.extend(inner);
            self.statement();
            self.compound_end = true;
            return Ok(Some(end + 1));
        }
        if start && compound == Some("[[") && sticky(SPACE_NEXT, input, index + 2).is_some() {
            let end = conditional(input, index + 2, depth, cx, &mut self.commands)?;
            if self.crosses_heredoc(index, end) {
                return Err(HEREDOC);
            }
            self.statement();
            self.compound_end = true;
            return Ok(Some(end + 1));
        }
        Ok(None)
    }

    fn set_pattern_started(&mut self) {
        if let Some(last) = self.structures.last_mut() {
            last.pattern_started = true;
        }
    }

    fn keyword(
        &mut self,
        index: usize,
        depth: usize,
        cx: &mut Context,
    ) -> Result<Option<usize>, Opaque> {
        let input = self.input;
        if !at(input, index).is_some_and(|byte| byte.is_ascii_alphabetic() || byte == b'_') {
            return Ok(None);
        }
        let token = token(input, index);
        let end = index + token.map_or(0, str::len);
        let words = self.words.len();
        if let Some(last) = self.structures.last_mut() {
            if last.kind == Kind::Case && last.phase == Phase::Header && token == Some("in") {
                if words != 1 || self.has_redirect {
                    return Err(COMPOUND);
                }
                self.finish_command(cx, false, false);
                if let Some(last) = self.structures.last_mut() {
                    last.phase = Phase::Pattern;
                    last.pattern_started = false;
                }
                return Ok(Some(end));
            }
            if last.kind == Kind::For
                && matches!(last.phase, Phase::Header | Phase::Do)
                && !last.saw_in
                && !last.parenthesized
                && token == Some("in")
                && (last.phase == Phase::Do || words >= 1)
            {
                last.saw_in = true;
                last.phase = Phase::Header;
                return Ok(Some(end));
            }
            if last.phase == Phase::Pattern
                && !last.pattern_started
                && words == 0
                && token == Some("esac")
            {
                self.structures.pop();
                self.statement();
                self.compound_end = true;
                return Ok(Some(end));
            }
            // POSIX `for name do` omits the in list.
            if last.kind == Kind::For
                && last.phase == Phase::Header
                && !last.saw_in
                && words == 1
                && !self.has_redirect
                && token == Some("do")
            {
                self.finish_command(cx, false, false);
                if let Some(last) = self.structures.last_mut() {
                    last.phase = Phase::Do;
                }
            }
        }
        let header = self.in_header();
        let doing = matches!(self.structure(), Some((_, Phase::Do)));
        if let Some(word @ ("then" | "elif" | "else" | "fi" | "do" | "done" | "esac")) = token
            && self.words.is_empty()
            && !self.redirect_target
            && (!header || (word == "do" && doing))
        {
            // Bash and Dash read a reserved word after a redirect as a command word, while Zsh reads a
            // keyword.
            if (self.has_redirect && cx.dialect != Dialect::Zsh) || !self.end(cx) {
                return Err(COMPOUND);
            }
            let last = self.structures.last_mut().ok_or(COMPOUND)?;
            let looping = matches!(
                last.kind,
                Kind::For | Kind::While | Kind::Until | Kind::Repeat
            );
            let ready = last.count > 0;
            let (allowed, next) = match word {
                "then" => (
                    last.kind == Kind::If && last.phase == Phase::Condition && ready,
                    Some(Phase::Body),
                ),
                "elif" | "else" => (
                    last.kind == Kind::If && last.phase == Phase::Body && ready && !last.saw_else,
                    Some(if word == "elif" {
                        Phase::Condition
                    } else {
                        Phase::Body
                    }),
                ),
                "do" => (
                    looping
                        && matches!(last.phase, Phase::Condition | Phase::Do)
                        && (matches!(last.kind, Kind::For | Kind::Repeat) || ready),
                    Some(Phase::Body),
                ),
                "fi" => (
                    last.kind == Kind::If && last.phase == Phase::Body && ready,
                    None,
                ),
                "done" => (looping && last.phase == Phase::Body && ready, None),
                _ => (last.kind == Kind::Case && last.phase != Phase::Header, None),
            };
            if !allowed {
                return Err(COMPOUND);
            }
            if let Some(phase) = next {
                last.phase = phase;
                last.count = 0;
                if matches!(word, "elif" | "else") {
                    last.saw_else = word == "else";
                }
                return Ok(Some(end));
            }
            self.structures.pop();
            self.statement();
            self.compound_end = true;
            return Ok(Some(end));
        }
        if !self.at_start() {
            return Ok(None);
        }
        let head = function_head(input, index);
        if head > 0 {
            return Ok(Some(index + head));
        }
        let kind = match token {
            Some("if") => Some(Kind::If),
            Some("while") => Some(Kind::While),
            Some("until") => Some(Kind::Until),
            Some("for" | "select") => Some(Kind::For),
            Some("case") => Some(Kind::Case),
            Some("repeat") if cx.dialect != Dialect::Bash => Some(Kind::Repeat),
            _ => None,
        };
        if let Some(kind) = kind {
            if depth + self.structures.len() >= MAX_DEPTH {
                return Err(COMPOUND);
            }
            let header = matches!(kind, Kind::For | Kind::Case | Kind::Repeat);
            self.structures.push(Structure {
                kind,
                phase: if header {
                    Phase::Header
                } else {
                    Phase::Condition
                },
                count: 0,
                saw_else: false,
                saw_in: false,
                pattern_started: false,
                parenthesized: false,
            });
            // The compound command itself satisfies a preceding list operator.
            self.dangling = false;
            return Ok(Some(end));
        }
        Ok(match token {
            Some("coproc") => sticky_group(COPROC, input, index),
            Some("time") => sticky_group(TIME, input, index),
            _ => None,
        })
    }
}

/// Scans a list of commands up to `close` and returns the index of what closed it. A group shares its
/// parent's heredocs; a substitution starts its own.
fn list(
    input: &str,
    start: usize,
    depth: usize,
    cx: &mut Context,
    close: Close,
    heredocs: Option<&mut Vec<Heredoc>>,
    outer: Option<&mut Text>,
) -> Result<(Vec<Id>, usize), Opaque> {
    if depth > MAX_DEPTH || cx.remaining < 0 {
        return Err(STRUCTURE);
    }
    let mut own = Vec::new();
    let shared = heredocs.is_some();
    let mut state = State {
        input,
        commands: Vec::new(),
        nested: Vec::new(),
        words: Vec::new(),
        raw: Vec::new(),
        heredocs: heredocs.unwrap_or(&mut own),
        structures: Vec::new(),
        text: Text::default(),
        started: false,
        word_start: start,
        word_end: start,
        command_start: None,
        redirect_words: None,
        redirect_prefix: None,
        ampersand_words: None,
        command_word: None,
        assignment: false,
        unsafe_head: false,
        invalid: None,
        redirect_target: false,
        dup: false,
        here_string: false,
        has_redirect: false,
        file_redirect: false,
        compound_end: false,
        dangling: false,
        outer,
    };
    let mut index = start;
    while let Some(char) = at(input, index) {
        cx.tick()?;
        let next = at(input, index + 1);
        // Line continuations are removed before tokens are read.
        if char == b'\\' && next == Some(b'\n') {
            index += 2;
            continue;
        }
        if !state.started {
            state.word_start = index;
            if char == b' ' || char == b'\t' {
                index += 1;
                continue;
            }
            if char == b'}' {
                if state.words.is_empty()
                    && !state.redirect_target
                    && matches!(close, Close::Brace | Close::Nofork)
                    && state.structures.is_empty()
                    && (shared || state.heredocs.is_empty())
                    && (close == Close::Nofork || sticky(BRACE_CLOSE, input, index + 1).is_some())
                {
                    return state.close(cx, index);
                }
                return Err(if state.structures.is_empty() {
                    STRUCTURE
                } else {
                    COMPOUND
                });
            }
            if let Some(after) = state.command_start(index, depth, cx)? {
                index = after;
                continue;
            }
        }
        if char == b'\\' && next.is_none() {
            return Err("unterminated-escape");
        }
        if !state.assignment
            && (b"'\"\\".contains(&char) || (char == b'$' && matches!(next, Some(b'\'' | b'"'))))
        {
            state.unsafe_head = true;
        }
        let in_pattern = matches!(state.structure(), Some((_, Phase::Pattern)));
        // Elsewhere a parenthesized group inside a word is a Zsh glob qualifier, which can run code.
        let array = (char == b'=' || char == b'(')
            && state.assignment
            && state.text.word.len() > 1
            && state.text.word.ends_with('=')
            && !state.text.word.ends_with("==")
            && state
                .command_word
                .is_none_or(|name| has(ASSIGNING, state.raw.get(name)));
        if char == b'=' && (!state.started || array) && next == Some(b'(') {
            let end = nested(
                input,
                index + 2,
                depth,
                cx,
                &mut state.nested,
                Close::Paren,
                None,
            )?;
            state.started = true;
            state.text.word.push_str(&input[index..=end]);
            index = end + 1;
            state.word_end = index;
            continue;
        }
        if b"\\$'\"`<>".contains(&char) {
            let bracket = !state.assignment
                && state.command_word.is_some()
                && !has(DECLARATIONS, state.raw.first());
            let end = unit(
                input,
                index,
                depth,
                cx,
                &mut state.nested,
                Mode::Word,
                bracket,
                Some(&mut state.text),
            )?;
            if let Some(end) = end {
                state.started = true;
                index = end;
                state.word_end = index;
                continue;
            }
        }
        if char == b'['
            && !in_pattern
            && !state.assignment
            && !state.unsafe_head
            && state.command_word.is_none()
            && found(r"\A[A-Za-z_][A-Za-z0-9_]*\z", &state.text.word)
        {
            let mut inner = Vec::new();
            let rules = &ASSIGNMENT_SUBSCRIPT;
            let mut text = Text::default();
            let end = subscript(input, index + 1, depth, cx, &mut inner, rules, &mut text)?;
            if operator(input, end + 1, &["+=", "="])?.is_some() {
                // Dash has no arrays and word-splits unquoted expansions inside `name[subscript]=value`.
                if cx.dialect == Dialect::Posix && input[index + 1..end].contains(['$', '`']) {
                    return Err(STRUCTURE);
                }
                state.nested.extend(inner);
                state.assignment = true;
                state.text.word.push_str(&input[index..=end]);
                index = end + 1;
                state.word_end = index;
                continue;
            }
        }
        if char == b'('
            && (array
                || ((in_pattern || cx.dialect == Dialect::Bash)
                    && state.text.word.ends_with(['?', '*', '+', '@', '!'])))
        {
            let end = array_or_pattern(input, index, depth + 1, cx, &mut state.nested, array)?;
            if state.crosses_heredoc(index, end) {
                return Err(HEREDOC);
            }
            // Zsh ends an array assignment at its closing parenthesis, so text right after it starts a
            // command.
            if array && !ends(" \t\n;&|<>)", at(input, end + 1)) {
                return Err(STRUCTURE);
            }
            state.started = true;
            state.text.word.push_str(&input[index..=end]);
            index = end + 1;
            state.word_end = index;
            continue;
        }
        if char == b'#' && !state.started {
            let Some(newline) = find(input, '\n', index) else {
                break;
            };
            index = newline;
            continue;
        }
        if b"<>&|;\n".contains(&char) {
            index = state.operator(index, depth, cx)?;
            continue;
        }
        if in_pattern && char == b')' {
            state.finish_word(cx);
            continue;
        }
        if char == b')' {
            if close != Close::Paren
                || !state.structures.is_empty()
                || (!shared && !state.heredocs.is_empty())
            {
                return Err(COMPOUND);
            }
            return state.close(cx, index);
        }
        if char == b'(' {
            if cx.dialect == Dialect::Zsh
                && state.started
                && !in_pattern
                && let Some(end) = sticky_group(ZSH_QUALIFIER, input, index)
            {
                state.text.push(&input[index..end]);
                index = end;
                state.word_end = index;
                continue;
            }
            return Err(if state.started { EXECUTION } else { COMPOUND });
        }
        if char == b' ' || char == b'\t' {
            state.finish_word(cx);
            index += 1;
            continue;
        }
        let whole = letter(input, index);
        if space(whole) {
            return Err(STRUCTURE);
        }
        state.started = true;
        if char == b'='
            && !state.assignment
            && !state.unsafe_head
            && found(r"\A[A-Za-z_][A-Za-z0-9_]*\+?\z", &state.text.word)
        {
            state.assignment = true;
        }
        index += whole.len_utf8();
        state.text.push(&input[index - whole.len_utf8()..index]);
        state.word_end = index;
    }
    if close != Close::End {
        return Err(if close == Close::Paren {
            SUBSTITUTION
        } else {
            STRUCTURE
        });
    }
    if !state.heredocs.is_empty() {
        return Err(HEREDOC);
    }
    state.close(cx, input.len())
}

/// The length of a function definition's name. Blanks, comments, and newlines before the body stay for
/// the caller, where newlines start heredoc bodies.
fn function_head(input: &str, start: usize) -> usize {
    let Some(head) = matched(FUNCTION_HEAD, rest(input, start)) else {
        return 0;
    };
    let name = head.get(2).map(|name| name.as_str());
    let defines = if head.get(1).is_some() {
        name.is_some()
    } else {
        head.get(3).is_some() && !name.is_some_and(|name| NOT_FUNCTIONS.contains(&name))
    };
    let end = head.get(0).map_or(0, |all| all.end());
    if !defines || sticky(FUNCTION_BODY, input, start + end).is_none() {
        return 0;
    }
    end - head.get(4).map_or(0, |gap| gap.len())
}

/// Scans one quoting or expansion unit at `index` into `commands`, appending its text when given a
/// sink. Returns where it ends, or `None` when the character is ordinary text.
#[expect(
    clippy::too_many_arguments,
    reason = "one call per parser position, as in scan.ts"
)]
fn unit(
    input: &str,
    index: usize,
    depth: usize,
    cx: &mut Context,
    commands: &mut Vec<Id>,
    mode: Mode,
    bracket: bool,
    mut text: Option<&mut Text>,
) -> Result<Option<usize>, Opaque> {
    let char = at(input, index).unwrap_or(0);
    let next = at(input, index + 1).unwrap_or(0);
    if char == b'\\' {
        if mode == Mode::Quoted && !b"$`\"\\\n".contains(&next) {
            return Ok(None);
        }
        let end = match rest(input, index + 1).chars().next() {
            Some(letter) => index + 1 + letter.len_utf8(),
            None => index + 1,
        };
        if let Some(text) = text
            && next != b'\n'
        {
            text.push(&input[index + 1..end]);
        }
        return Ok(Some(end));
    }
    let zsh = cx.dialect != Dialect::Bash;
    if char == b'$' && zsh && zsh_evaluates(input, index) {
        return Err(EXECUTION);
    }
    if char == b'$'
        && zsh
        && mode != Mode::Arithmetic
        && let Some(after) = sticky(ZSH_SUBSCRIPT, input, index)
    {
        let mut inner = Text::default();
        let rules = if mode == Mode::Quoted {
            &QUOTED_SUBSCRIPT
        } else {
            &SUBSCRIPT
        };
        let end = subscript(input, after, depth, cx, commands, rules, &mut inner)?;
        if let Some(text) = text {
            text.word.push_str(&input[index..after]);
            text.word.push_str(&inner.word);
            text.word.push(']');
        }
        return Ok(Some(end + 1));
    }
    let opener = match char {
        b'$' => operator(input, index, &["$$", "$((", "$(", "${", "$[", "$'", "$\""])?,
        b'<' if mode == Mode::Word => operator(input, index, &["<("])?,
        b'>' if mode == Mode::Word => operator(input, index, &[">("])?,
        _ => None,
    };
    if opener == Some("$$") {
        let quote = sticky(CONTINUATION, input, index + 2).unwrap_or(index + 2);
        if at(input, quote) == Some(b'\'') {
            let end = find(input, '\'', quote + 1).ok_or(QUOTE)?;
            // Zsh and Bash 3.2 inside ${...} can parse $$'...' with ANSI-C escapes while Bash 5 and Dash
            // treat $$ as the process ID.
            if input[quote + 1..end].contains('\\') && find(input, '\'', end + 1).is_some() {
                return Err(QUOTE);
            }
        }
        if let Some(text) = text {
            text.word.push_str("$$");
        }
        return Ok(Some(index + 2));
    }
    if opener == Some("$'") && mode == Mode::Word {
        let (value, end) = ansi_quote(input, index + 1, cx.dialect, true)?;
        let first = find(input, '\'', index + 2).ok_or(QUOTE)?;
        // Dash does not support $'...' and closes the single-quoted span at the first `'`, even after `\`.
        if end != first {
            let after_pid = zsh && index >= 2 && at(input, index - 2) == Some(b'$');
            let differs = cx.dialect == Dialect::Posix
                && (find(input, '\'', first + 1).is_none_or(|second| second < end)
                    || found("[#\"\n]|\\\\'", rest(input, first + 1)));
            if after_pid || differs {
                return Err(QUOTE);
            }
        }
        if let Some(text) = text {
            text.push(&value);
        }
        return Ok(Some(end + 1));
    }
    if opener == Some("$'") && mode == Mode::Arithmetic {
        let value = match ansi_quote(input, index + 1, cx.dialect, true) {
            Ok((value, end))
                if Some(end) == find(input, '\'', index + 2)
                    && !value.contains(['(', ')', '[', ']', ';', '"', '}']) =>
            {
                value
            }
            _ => return Err(STRUCTURE),
        };
        if let Some(text) = text.as_deref_mut() {
            text.push(&value);
        }
        return span(
            input,
            index + 2,
            depth,
            cx,
            commands,
            &ARITHMETIC_QUOTE,
            bracket,
            text,
        )
        .map(|end| Some(end + 1));
    }
    if char == b'\'' && mode == Mode::Word {
        let end = find(input, '\'', index + 1).ok_or(QUOTE)?;
        if let Some(text) = text {
            text.push(&input[index + 1..end]);
        }
        return Ok(Some(end + 1));
    }
    let quoted = match (char, mode) {
        (b'\'', Mode::Arithmetic) => Some((index + 1, &ARITHMETIC_QUOTE)),
        (b'$', Mode::Word) if opener == Some("$\"") => Some((index + 2, &DOUBLE)),
        (b'"', Mode::Arithmetic) => Some((index + 1, &ARITHMETIC_DOUBLE)),
        (b'"', Mode::Word) => Some((index + 1, &DOUBLE)),
        _ => None,
    };
    if let Some((start, rules)) = quoted {
        return span(input, start, depth, cx, commands, rules, bracket, text)
            .map(|end| Some(end + 1));
    }
    let end = match opener {
        Some("<(" | ">(") => Some(nested(
            input,
            index + 2,
            depth,
            cx,
            commands,
            Close::Paren,
            None,
        )?),
        Some("$((" | "$(" | "${" | "$[") => Some(dollar(
            input,
            index,
            depth,
            cx,
            commands,
            mode != Mode::Word,
            bracket,
            text.as_deref_mut(),
        )?),
        _ if char == b'`' => {
            if depth >= MAX_DEPTH {
                return Err(SUBSTITUTION);
            }
            let quoted = mode != Mode::Word;
            Some(backtick(
                input,
                index,
                depth + 1,
                cx,
                commands,
                quoted,
                text.as_deref_mut(),
            )?)
        }
        _ => None,
    };
    let Some(end) = end else {
        if char == b'$' && (next.is_ascii_alphanumeric() || b"_@*#?$!-".contains(&next)) {
            if let Some(text) = text {
                text.word.push('$');
            }
            return Ok(Some(index + 1));
        }
        return Ok(None);
    };
    if let Some(text) = text {
        text.word.push_str(&input[index..=end]);
    }
    Ok(Some(end + 1))
}

/// The end of Zsh flags in `${(…)` that neither evaluate nor glob a value, and whether they include the
/// indirection flag. `s` and `j` take an argument between repeated delimiters.
fn zsh_flags(input: &str, start: usize) -> Option<(usize, bool)> {
    let mut letters = rest(input, start)
        .strip_prefix("${(")?
        .char_indices()
        .peekable();
    let mut indirect = false;
    while let Some((offset, letter)) = letters.next() {
        match letter {
            ')' => return Some((start + 3 + offset + 1, indirect)),
            'q' => {
                letters.next_if(|(_, next)| *next == '+');
            }
            's' | 'j' => {
                let (_, delimiter) = letters.next()?;
                if matches!(delimiter, '(' | '{' | '[' | '<' | '\\') {
                    return None;
                }
                loop {
                    let (_, letter) = letters.next()?;
                    if letter == delimiter {
                        break;
                    }
                    if letter == ')' {
                        return None;
                    }
                }
            }
            letter if "@AaBbCcDEfFikLMmNnOoPStUuVvWwXZz0-".contains(letter) => {
                indirect |= letter == 'P';
            }
            'p' => {}
            _ => return None,
        }
    }
    None
}

/// Zsh flag groups such as ${(e)name} evaluate a value, and a modifier run with ~, such as $^~name or
/// ${(f)~name}, globs it, which can run glob qualifier code.
fn zsh_evaluates(input: &str, index: usize) -> bool {
    let mut next = index + 1;
    if rest(input, next).starts_with("{\\\n") {
        return true;
    }
    if rest(input, next).starts_with("{(") {
        match zsh_flags(input, index) {
            Some((end, _)) => next = end,
            None => return true,
        }
    }
    if at(input, next) == Some(b'{') {
        next += 1;
    }
    sticky(ZSH_GLOB_MODIFIER, input, next).is_some()
}

/// Whether an expansion in the text runs when the shell evaluates it. Arithmetic evaluation expands
/// `name[subscript]` again, so a literal expansion in text the shell evaluates as arithmetic can run:
/// (( )), $(( )), $[ ], subscripts, ${name:offset:length}, let operands, and the arithmetic operands of
/// [[ ]]. Builtins that name or bind a variable from an operand evaluate its subscript, so a literal
/// expansion there runs when the operand also has a bracket; a command substitution's words stand in for
/// the output it supplies. Values bound for later reach evaluation when a variable sink appears in the
/// command. Text that reaches arithmetic only at runtime remains out of reach.
fn evaluates(text: &Text, evaluation: Evaluation, cx: &mut Context) -> bool {
    let combined = format!("{} {}", text.literal, text.output);
    let expansion = found(EXPANSION, &combined);
    // Escapes reach the value through $'...' or a substitution's printf, echo -e, or tr.
    let dynamic = expansion || found(ESCAPES, &combined);
    let bracket = combined.contains('[');
    cx.bound_dollar |= dynamic || text.literal.contains(['$', '`']);
    cx.bound_open |= dynamic || text.literal.contains(['(', '{', '`']);
    // A substitution's output can hold `[` that the script never spells (printf '\x5b', tr, base64 -d).
    cx.bound_bracket |= dynamic || bracket || !trim(&text.output).is_empty();
    if evaluation == Evaluation::Deferred {
        return false;
    }
    cx.sink_bracket |= bracket || text.word.contains('[');
    if evaluation == Evaluation::Arithmetic {
        cx.variable_sink |= names_variable(&text.word);
        return expansion;
    }
    cx.variable_sink |= bracket || text.word.contains('$');
    bracket && expansion
}

/// Whether arithmetic text reads a variable: a name, or a `$` other than $?, $#, $!, $- and $$.
fn names_variable(word: &str) -> bool {
    let bytes = word.as_bytes();
    bytes.iter().enumerate().any(|(index, byte)| {
        byte.is_ascii_alphabetic()
            || *byte == b'_'
            || (*byte == b'$'
                && match bytes.get(index + 1) {
                    Some(b'?' | b'#' | b'!' | b'-') => false,
                    Some(b'$') => bytes.get(index + 2) == Some(&b'['),
                    _ => true,
                })
    })
}

/// Scans a subscript after its `[`; indexed arrays evaluate it as arithmetic.
fn subscript(
    input: &str,
    start: usize,
    depth: usize,
    cx: &mut Context,
    commands: &mut Vec<Id>,
    rules: &Span,
    text: &mut Text,
) -> Result<usize, Opaque> {
    let end = span(input, start, depth, cx, commands, rules, false, Some(text))?;
    cx.sink_bracket = true;
    if evaluates(text, Evaluation::Arithmetic, cx) {
        return Err(EXECUTION);
    }
    Ok(end)
}

/// Scans to the span's unnested close character and returns its index; a span without one runs to the end.
#[expect(
    clippy::too_many_arguments,
    reason = "one call per parser position, as in scan.ts"
)]
fn span(
    input: &str,
    start: usize,
    depth: usize,
    cx: &mut Context,
    commands: &mut Vec<Id>,
    rules: &Span,
    bracket: bool,
    mut text: Option<&mut Text>,
) -> Result<usize, Opaque> {
    let mut nesting = 0;
    let mut index = start;
    while let Some(char) = at(input, index) {
        cx.tick()?;
        let closes = Some(char) == rules.close;
        let opens = Some(char) == rules.open;
        if closes && nesting == 0 {
            return Ok(index);
        }
        // A `#` after a digit is a base prefix, and after `$` the parameter $#.
        let based = char == b'#'
            && index > 0
            && at(input, index - 1).is_some_and(|last| last.is_ascii_digit() || last == b'$');
        if rules.reject.contains(&char) && !based {
            return Err(STRUCTURE);
        }
        if opens {
            nesting += 1;
            if nesting + depth > MAX_DEPTH {
                return Err(STRUCTURE);
            }
        }
        if closes {
            nesting -= 1;
        }
        if !opens
            && !closes
            && let Some(end) = unit(
                input,
                index,
                depth,
                cx,
                commands,
                rules.mode,
                bracket,
                text.as_deref_mut(),
            )?
        {
            index = end;
            continue;
        }
        let next = at(input, index + 1);
        let end = if char == b'\\' && next.is_some() && (next == rules.open || next == rules.close)
        {
            index + 2
        } else {
            index + letter(input, index).len_utf8()
        };
        if let Some(text) = text.as_deref_mut() {
            text.push(&input[index..end]);
        }
        index = end;
    }
    if rules.close.is_some() {
        Err(QUOTE)
    } else {
        Ok(input.len())
    }
}

/// Scans a nested list such as a command or process substitution and returns its closing index.
fn nested(
    input: &str,
    start: usize,
    depth: usize,
    cx: &mut Context,
    commands: &mut Vec<Id>,
    close: Close,
    text: Option<&mut Text>,
) -> Result<usize, Opaque> {
    let (inner, end) = list(input, start, depth + 1, cx, close, None, text)?;
    commands.extend(inner);
    Ok(end)
}

/// The first listed operator at `index`. Shells disagree about operators split by line continuations.
fn operator(
    input: &str,
    index: usize,
    operators: &[&'static str],
) -> Result<Option<&'static str>, Opaque> {
    let bytes = input.as_bytes();
    let (mut text, mut length, mut cursor) = ([0; 3], 0, index);
    while length < 3 && cursor < bytes.len() {
        if bytes[cursor..].starts_with(b"\\\n") {
            cursor += 2;
            continue;
        }
        text[length] = bytes[cursor];
        length += 1;
        cursor += 1;
    }
    let found = operators
        .iter()
        .find(|candidate| text[..length].starts_with(candidate.as_bytes()));
    match found {
        Some(operator) if !bytes[index..].starts_with(operator.as_bytes()) => Err(STRUCTURE),
        found => Ok(found.copied()),
    }
}

/// Scans an expansion that opens with `$((`, `$(`, `${` or `$[` and returns its closing index.
#[expect(
    clippy::too_many_arguments,
    reason = "one call per parser position, as in scan.ts"
)]
fn dollar(
    input: &str,
    start: usize,
    depth: usize,
    cx: &mut Context,
    commands: &mut Vec<Id>,
    quoted: bool,
    bracket: bool,
    text: Option<&mut Text>,
) -> Result<usize, Opaque> {
    if depth >= MAX_DEPTH {
        return Err(SUBSTITUTION);
    }
    let source = rest(input, start);
    if source.starts_with("$((")
        && let Some(end) = arithmetic(input, start + 3, depth + 1, cx, commands, &ARITHMETIC)?
    {
        return Ok(end);
    }
    if source.starts_with("$(") {
        return nested(input, start + 2, depth, cx, commands, Close::Paren, text);
    }
    if let Some(open) = sticky(NOFORK, input, start) {
        return nested(input, open, depth, cx, commands, Close::Nofork, text);
    }
    if let Some(inside) = source.strip_prefix("${") {
        // Literal text in parameter words reaches the enclosing word's value.
        let mut inner = Text::default();
        let end = parameter(
            input,
            start + 2,
            depth + 1,
            cx,
            commands,
            quoted,
            &mut inner,
        )?;
        // ${!name} and Zsh ${(P)name} evaluate the subscript in the referenced name.
        let indirect = found(r"\A(?:\\\n)*!", inside)
            || (cx.dialect != Dialect::Bash
                && zsh_flags(input, start).is_some_and(|(_, indirect)| indirect));
        if indirect {
            cx.variable_sink = true;
            if evaluates(&inner, Evaluation::Binding, cx) {
                return Err(EXECUTION);
            }
        }
        if let Some(text) = text {
            text.literal.push_str(&inner.literal);
            text.output.push_str(&inner.output);
        }
        return Ok(end);
    }
    // Dash leaves `$[` literal, which splits words differently; Bash and Zsh always read arithmetic.
    if !bracket && cx.dialect == Dialect::Posix {
        return Err(SUBSTITUTION);
    }
    let mut inner = Text::default();
    let rules = &BRACKET_ARITHMETIC;
    let end = span(
        input,
        start + 2,
        depth + 1,
        cx,
        commands,
        rules,
        true,
        Some(&mut inner),
    )?;
    if evaluates(&inner, Evaluation::Arithmetic, cx) {
        return Err(EXECUTION);
    }
    Ok(end)
}

/// Scans the text of ((...)) after its opening parentheses and returns the index of the last one.
/// `None` when the text closes with a single parenthesis, which makes it a nested subshell instead.
fn arithmetic(
    input: &str,
    start: usize,
    depth: usize,
    cx: &mut Context,
    commands: &mut Vec<Id>,
    rules: &Span,
) -> Result<Option<usize>, Opaque> {
    let mut inner = Vec::new();
    let mut text = Text::default();
    let end = span(
        input,
        start,
        depth,
        cx,
        &mut inner,
        rules,
        true,
        Some(&mut text),
    )
    .map_err(|_| STRUCTURE)?;
    if operator(input, end, &["))"])?.is_none() {
        return Ok(None);
    }
    if evaluates(&text, Evaluation::Arithmetic, cx) {
        return Err(EXECUTION);
    }
    commands.extend(inner);
    Ok(Some(end + 1))
}

fn backtick(
    input: &str,
    start: usize,
    depth: usize,
    cx: &mut Context,
    commands: &mut Vec<Id>,
    quoted: bool,
    text: Option<&mut Text>,
) -> Result<usize, Opaque> {
    let mut source = String::new();
    let mut index = start + 1;
    while let Some(char) = at(input, index) {
        cx.tick()?;
        if char == b'`' {
            let (inner, _) =
                list(&source, 0, depth, cx, Close::End, None, text).map_err(|_| SUBSTITUTION)?;
            commands.extend(inner);
            return Ok(index);
        }
        let next = at(input, index + 1).unwrap_or(0);
        if char == b'\\' && (b"$`\\\n".contains(&next) || (quoted && next == b'"')) {
            if next != b'\n' {
                source.push(char::from(next));
            }
            index += 2;
            continue;
        }
        let whole = letter(input, index);
        source.push(whole);
        index += whole.len_utf8();
    }
    Err(SUBSTITUTION)
}

fn parameter(
    input: &str,
    start: usize,
    depth: usize,
    cx: &mut Context,
    commands: &mut Vec<Id>,
    quoted: bool,
    text: &mut Text,
) -> Result<usize, Opaque> {
    let zsh = cx.dialect != Dialect::Bash;
    let name_start = sticky(PARAMETER_PREFIX, input, start).unwrap_or(start);
    // The operands of ${name:offset:length} are arithmetic, and ${name:=word} or ${name=word} binds a
    // variable.
    let mut colon = sticky(PARAMETER_NAME, input, name_start);
    let name = colon.map_or(String::new(), |end| {
        input[name_start..end].replace("\\\n", "")
    });
    let special = r"\A(?:(?:dis_)?(?:functions|[gs]?aliases)|options|commands)\z";
    if zsh
        && (name == "NULLCMD"
            || name == "READNULLCMD"
            || (found(special, &name) && ends("[=:", colon.and_then(|end| at(input, end)))))
    {
        return Err(EXECUTION);
    }
    if name == "PS4" {
        cx.eval_sink = true;
    }
    let mut evaluation = None;
    let (mut word_offset, mut literal_offset) = (0, 0);
    let mut index = start;
    while let Some(char) = at(input, index) {
        cx.tick()?;
        let next = at(input, index + 1);
        if char == b'}' {
            if let Some(evaluation) = evaluation {
                let bound = Text {
                    word: text.word[word_offset..].to_owned(),
                    literal: text.literal[literal_offset..].to_owned(),
                    output: text.output.clone(),
                };
                if evaluates(&bound, evaluation, cx) {
                    return Err(EXECUTION);
                }
            }
            return Ok(index);
        }
        if Some(index) == colon && evaluation.is_none() {
            if char == b':' && !ends("-=?+", next) {
                evaluation = Some(Evaluation::Arithmetic);
            }
            if char == b'=' || (char == b':' && next == Some(b'=')) {
                evaluation = Some(Evaluation::Deferred);
            }
            if evaluation.is_some() {
                word_offset = text.word.len();
                literal_offset = text.literal.len();
            }
        }
        // Bash ${name@P} evaluates the value as prompt text.
        if char == b'@' && sticky(PARAMETER_PROMPT, input, index).is_some() {
            return Err(EXECUTION);
        }
        // Zsh globs an unquoted parameter's words, where a parenthesized group can be a glob qualifier.
        if !quoted && zsh && char == b'(' && index > start {
            return Err(EXECUTION);
        }
        if quoted && char == b'\'' && at(input, index - 1) == Some(b'$') {
            text.literal
                .push_str(&ansi_quote(input, index, cx.dialect, true)?.0);
        }
        let indexed = Some(index) == colon && char == b'[';
        let end = if indexed {
            let mut inner = Text::default();
            Some(
                subscript(
                    input,
                    index + 1,
                    depth,
                    cx,
                    commands,
                    &SUBSCRIPT,
                    &mut inner,
                )? + 1,
            )
        } else if quoted && (char == b'\'' || char == b'"') {
            let rules = if char == b'"' {
                &DOUBLE
            } else {
                &PARAMETER_QUOTE
            };
            Some(
                span(
                    input,
                    index + 1,
                    depth,
                    cx,
                    commands,
                    rules,
                    false,
                    Some(&mut *text),
                )? + 1,
            )
        } else {
            let mode = if quoted { Mode::Quoted } else { Mode::Word };
            unit(
                input,
                index,
                depth,
                cx,
                commands,
                mode,
                false,
                Some(&mut *text),
            )?
        };
        let Some(end) = end else {
            let whole = letter(input, index).len_utf8();
            text.push(&input[index..index + whole]);
            index += whole;
            continue;
        };
        // Bash 3.2 ends a double-quoted parameter at an unquoted `}` inside `$(...)`.
        let source = &input[index..end];
        if quoted && source.starts_with("$(") && source.contains('}') {
            return Err(SUBSTITUTION);
        }
        if indexed || (index == name_start && source.starts_with("${")) {
            colon = sticky(CONTINUATION, input, end);
        }
        index = end;
    }
    Err(SUBSTITUTION)
}

/// Scans the text of [[ ]] and returns the index of its last bracket.
fn conditional(
    input: &str,
    start: usize,
    depth: usize,
    cx: &mut Context,
    commands: &mut Vec<Id>,
) -> Result<usize, Opaque> {
    let mut words: Vec<Text> = Vec::new();
    let mut text = Text::default();
    let (mut started, mut has_word) = (false, false);
    let (mut parens, mut pattern) = (0_usize, 0_usize);
    let mut index = start;
    let flush = |words: &mut Vec<Text>, text: &mut Text, has_word: &mut bool| {
        if std::mem::take(has_word) {
            words.push(std::mem::take(text));
        }
    };
    let symbol = |char: u8| Text {
        word: char::from(char).into(),
        ..Text::default()
    };
    while let Some(char) = at(input, index) {
        cx.tick()?;
        if char == b'\\' && at(input, index + 1) == Some(b'\n') {
            index += 2;
            continue;
        }
        if !started {
            flush(&mut words, &mut text, &mut has_word);
        }
        if !started
            && char == b']'
            && operator(input, index, &["]]"])?.is_some()
            && sticky(BRACE_CLOSE, input, index + 2).is_some()
        {
            if parens != 0 {
                return Err(STRUCTURE);
            }
            // -v names a variable, -t in Zsh evaluates the descriptor, and arithmetic comparisons
            // evaluate both operands.
            for (at, word) in words.iter().enumerate() {
                let before = at
                    .checked_sub(1)
                    .map_or("", |last| words[last].word.as_str());
                let after = words.get(at + 1).map_or("", |next| next.word.as_str());
                let compared = (cx.dialect != Dialect::Bash && before == "-t")
                    || COMPARISONS.contains(&before)
                    || COMPARISONS.contains(&after);
                if (before == "-v" && evaluates(word, Evaluation::Binding, cx))
                    || (compared && evaluates(word, Evaluation::Arithmetic, cx))
                {
                    return Err(EXECUTION);
                }
            }
            return Ok(index + 1);
        }
        if !started && char == b'#' {
            index = find(input, '\n', index).ok_or(STRUCTURE)? + 1;
            continue;
        }
        if matches!(char, b' ' | b'\t' | b'\n') {
            if pattern == 0 {
                started = false;
            }
            index += 1;
            continue;
        }
        if char == b';' {
            return Err(STRUCTURE);
        }
        if char == b'(' || char == b')' {
            if char == b')' && parens == 0 {
                return Err(STRUCTURE);
            }
            let opens = char == b'(';
            let compares = words
                .last()
                .is_some_and(|last| matches!(last.word.as_str(), "=" | "==" | "!=" | "=~"));
            let in_pattern = pattern > 0 || (opens && compares);
            parens = if opens { parens + 1 } else { parens - 1 };
            index += 1;
            if in_pattern {
                pattern = if opens { pattern + 1 } else { pattern - 1 };
                started = true;
                has_word = true;
                text.push(if opens { "(" } else { ")" });
                continue;
            }
            flush(&mut words, &mut text, &mut has_word);
            words.push(symbol(char));
            started = false;
            continue;
        }
        let end = unit(
            input,
            index,
            depth,
            cx,
            commands,
            Mode::Word,
            true,
            Some(&mut text),
        )?;
        if end.is_none() && pattern == 0 && b"&|<>".contains(&char) {
            flush(&mut words, &mut text, &mut has_word);
            words.push(symbol(char));
            started = false;
            index += 1;
            continue;
        }
        started = true;
        has_word = true;
        index = end.unwrap_or_else(|| {
            let end = index + letter(input, index).len_utf8();
            text.push(&input[index..end]);
            end
        });
    }
    Err(STRUCTURE)
}

/// Scans a parenthesized array value or `case` pattern and returns its closing index.
fn array_or_pattern(
    input: &str,
    start: usize,
    depth: usize,
    cx: &mut Context,
    commands: &mut Vec<Id>,
    array: bool,
) -> Result<usize, Opaque> {
    if depth > MAX_DEPTH {
        return Err(SUBSTITUTION);
    }
    // Array elements bind variables, so their decoded text is a subscript sink.
    let mut text = Text::default();
    let mut started = false;
    let mut index = start + 1;
    while let Some(char) = at(input, index) {
        cx.tick()?;
        let next = at(input, index + 1);
        if char == b'\\' && next == Some(b'\n') {
            index += 2;
            continue;
        }
        if array && matches!(char, b')' | b' ' | b'\t' | b'\n') {
            evaluates(&text, Evaluation::Deferred, cx);
            text.literal.clear();
            text.output.clear();
        }
        if char == b')' {
            return Ok(index);
        }
        if array && !started && char == b'#' {
            index = find(input, '\n', index).ok_or(SUBSTITUTION)? + 1;
            continue;
        }
        if char == b' ' || char == b'\t' || (array && char == b'\n') {
            started = false;
            index += 1;
            continue;
        }
        if array
            && started
            && char == b'('
            && cx.dialect == Dialect::Zsh
            && let Some(end) = sticky_group(ZSH_QUALIFIER, input, index)
        {
            text.literal.push_str(&input[index..end]);
            index = end;
            continue;
        }
        // Array elements are globbed, where a parenthesized group can be a Zsh glob qualifier.
        if matches!(char, b'\n' | b';' | b'&') || (array && matches!(char, b'|' | b'(')) {
            return Err(SUBSTITUTION);
        }
        started = true;
        let end = if array && char == b'=' && next == Some(b'(') {
            Some(nested(input, index + 2, depth, cx, commands, Close::Paren, None)? + 1)
        } else if char == b'(' {
            Some(array_or_pattern(input, index, depth + 1, cx, commands, array)? + 1)
        } else if char == b'[' {
            let mut inner = Text::default();
            Some(
                subscript(
                    input,
                    index + 1,
                    depth,
                    cx,
                    commands,
                    &SUBSCRIPT,
                    &mut inner,
                )? + 1,
            )
        } else {
            let sink = array.then_some(&mut text);
            unit(input, index, depth, cx, commands, Mode::Word, false, sink)?
        };
        index = end.unwrap_or_else(|| {
            let end = index + letter(input, index).len_utf8();
            text.literal.push_str(&input[index..end]);
            end
        });
    }
    Err(SUBSTITUTION)
}

/// Decodes $'...' from its quote and returns the value with the index of the closing quote.
fn ansi_quote(
    input: &str,
    start: usize,
    dialect: Dialect,
    unicode: bool,
) -> Result<(String, usize), Opaque> {
    let mut value = String::new();
    let mut index = start + 1;
    while let Some(char) = rest(input, index).chars().next() {
        if char == '\'' {
            return Ok((value, index));
        }
        index += char.len_utf8();
        if char != '\\' {
            value.push(char);
            continue;
        }
        let Some(escaped) = rest(input, index).chars().next() else {
            break;
        };
        index += escaped.len_utf8();
        let plain = match escaped {
            'a' => Some('\x07'),
            'b' => Some('\x08'),
            'e' | 'E' => Some('\x1b'),
            'f' => Some('\x0c'),
            'n' => Some('\n'),
            'r' => Some('\r'),
            't' => Some('\t'),
            'v' => Some('\x0b'),
            '\\' | '\'' | '"' | '?' => Some(escaped),
            _ => None,
        };
        if let Some(plain) = plain {
            value.push(plain);
            continue;
        }
        let (from, base, limit) = match escaped {
            'x' => (index, 16, 2),
            'u' if unicode => (index, 16, 4),
            'U' if unicode => (index, 16, 8),
            '0'..='7' => (index - 1, 8, 3),
            _ => (index, 16, 0),
        };
        let digits = rest(input, from)
            .chars()
            .take(limit)
            .take_while(|digit| digit.is_digit(base))
            .count();
        if digits > 0 {
            let point = u32::from_str_radix(&input[from..from + digits], base).unwrap_or(0);
            match char::from_u32(point) {
                Some(letter) if point != 0 => value.push(letter),
                _ => return Err(ESCAPE),
            }
            index = from + digits;
            continue;
        }
        // Bash keeps the backslash of an unknown escape and Zsh drops it, so Posix, which covers both,
        // can't know the value. Bash 3.2 and 5 decode \c control escapes differently, and \u or \U stay
        // rejected where Unicode is. Zsh reads \C and \M as key escapes, and \x, \u or \U without digits
        // as NUL.
        let unknown = match dialect {
            Dialect::Posix => true,
            Dialect::Bash => escaped == 'c' || (!unicode && matches!(escaped, 'u' | 'U')),
            Dialect::Zsh => matches!(escaped, 'C' | 'M' | 'x' | 'u' | 'U'),
        };
        if unknown {
            return Err(ESCAPE);
        }
        if dialect == Dialect::Bash {
            value.push('\\');
        }
        value.push(escaped);
    }
    Err(QUOTE)
}

fn heredoc_delimiter(input: &str, start: usize, tabs: bool, dialect: Dialect) -> Option<Heredoc> {
    let mut heredoc = Heredoc {
        delimiter: String::new(),
        dash: None,
        quoted: false,
        tabs,
        end: start,
        binding: false,
        owned: false,
        owner: None,
    };
    let mut quote = None;
    let mut started = false;
    let mut index = start;
    while let Some(char) = rest(input, index).chars().next() {
        let after = index + char.len_utf8();
        if !started && (char == ' ' || char == '\t') {
            index = after;
            continue;
        }
        if !started && char == '#' {
            return None;
        }
        if quote.is_none() {
            if " \t\n;&|()<>".contains(char) {
                return started.then_some(heredoc);
            }
            if char == '$' && rest(input, after).starts_with("\\\n") {
                return None;
            }
            // Dash retains $ in $'...' heredoc delimiters while Bash and Zsh strip $.
            if rest(input, index).starts_with("$'") {
                let (value, end) = ansi_quote(input, index + 1, dialect, false).ok()?;
                if Some(end) != find(input, '\'', index + 2) {
                    return None;
                }
                let kept = heredoc
                    .dash
                    .take()
                    .unwrap_or_else(|| heredoc.delimiter.clone());
                heredoc.dash = Some(format!("{kept}${}", &input[index + 2..end]));
                heredoc.delimiter.push_str(&value);
                heredoc.quoted = true;
                started = true;
                index = end + 1;
                heredoc.end = index;
                continue;
            }
            // Bash strips $ from $"..." heredoc delimiters while Zsh and Dash retain $.
            if rest(input, index).starts_with("$\"") {
                return None;
            }
        }
        if quote == Some(char) {
            quote = None;
            index = after;
            heredoc.end = index;
            continue;
        }
        let mut kept = char;
        let mut end = after;
        if char == '\\' && quote != Some('\'') {
            let next = rest(input, after).chars().next()?;
            if next == '\n' {
                index = after + 1;
                continue;
            }
            // Double quotes only remove escapes for shell-special characters.
            if quote.is_none() || "$`\"\\".contains(next) {
                heredoc.quoted = true;
                kept = next;
                end = after + next.len_utf8();
            }
        } else if quote.is_none() && (char == '\'' || char == '"') {
            quote = Some(char);
            heredoc.quoted = true;
            started = true;
            index = after;
            heredoc.end = index;
            continue;
        }
        if let Some(dash) = &mut heredoc.dash {
            dash.push(kept);
        }
        heredoc.delimiter.push(kept);
        started = true;
        index = end;
        heredoc.end = index;
    }
    (started && quote.is_none()).then_some(heredoc)
}

/// The body that starts at `start`, and the index of the newline that ends its delimiter line.
fn heredoc_body<'a>(input: &'a str, start: usize, heredoc: &Heredoc) -> Option<(&'a str, usize)> {
    let body = start;
    let (mut start, mut line_start) = (start, start);
    let mut line = String::new();
    // Backslashes ending the joined line; an odd count continues it.
    let mut backslashes = 0;
    let longest = heredoc
        .delimiter
        .len()
        .max(heredoc.dash.as_ref().map_or(0, String::len));
    while start <= input.len() {
        let index = find(input, '\n', start).unwrap_or(input.len());
        let mut text = &input[start..index];
        if heredoc.tabs && start == line_start {
            text = text.trim_start_matches('\t');
        }
        let run = text.len() - text.trim_end_matches('\\').len();
        backslashes = if run == text.len() {
            backslashes + run
        } else {
            run
        };
        let continued = !heredoc.quoted && backslashes % 2 == 1 && index < input.len();
        // Joined lines only grow, so text past the delimiter's length cannot change the comparison.
        if line.len() <= longest {
            line.push_str(if continued {
                text.strip_suffix('\\').unwrap_or("")
            } else {
                text
            });
        }
        let first = start;
        start = index + 1;
        if continued {
            backslashes -= 1;
            continue;
        }
        if heredoc.dash.as_deref() == Some(line.as_str()) {
            return None;
        }
        if line == heredoc.delimiter {
            // Dash does not join backslash-continued delimiter lines; fail closed if a physical delimiter
            // follows.
            if first > line_start && rest(input, index + 1).contains(&heredoc.delimiter) {
                return None;
            }
            return Some((&input[body..line_start], index));
        }
        line.clear();
        backslashes = 0;
        line_start = start;
    }
    None
}
