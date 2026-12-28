//! Takes the comments and the spaces out of a script without changing what it does: strings,
//! templates, regular expressions, `/*! ... */` notices, source maps and each line break that ends
//! a statement stay. One that is cut or malformed is left as it is.

#[derive(Clone, Copy, PartialEq)]
enum Open {
    Paren,
    Condition,
    For,
    ForRest,
    Bracket,
    Block,
    Object,
    Function,
    Template,
}

/// Where an `import` or an `export` is.
#[derive(Clone, Copy, PartialEq)]
enum Module {
    None,
    Import,
    Export,
    Clause,
    ExpectFrom,
    From,
    As,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Word,
    Number,
    Private,
    Regex,
    Text,
    Template,
    Sign,
    Comment,
    LineComment,
}

#[derive(Clone, Copy, PartialEq)]
enum Space {
    None,
    Plain,
    Line,
}

const REGEX_WORDS: &str = " await case debugger default delete do else extends in instanceof new return throw typeof void yield ";
const TWO: &str = " == != <= >= << >> ** && || ?? += -= *= /= %= &= |= ^= ";
const THREE: &str = " === !== >>> <<= >>= **= &&= ||= ??= ";
const OPEN_AFTER: &str = " { ( [ , ; = => ? : . ?. ... ! ~ + - * ** / % & | ^ >>>= ";
const OPEN_BEFORE: &str = " ) ] } , ; : . ?. ";

/// Whether one of the words of a list is this one.
fn among(list: &str, word: &str) -> bool {
    list.split(' ').any(|own| own == word && !own.is_empty())
}

fn ends_line(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

fn space(c: char) -> bool {
    matches!(
        c,
        ' ' | '\t' | '\u{b}' | '\u{c}' | '\u{a0}' | '\u{feff}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}' | '\u{202f}' | '\u{205f}' | '\u{3000}'
    )
}

fn starts_word(c: char) -> bool {
    c.is_ascii_alphabetic()
        || matches!(c, '_' | '$')
        || (!c.is_ascii() && !space(c) && !ends_line(c))
}

fn in_word(c: char) -> bool {
    starts_word(c) || c.is_ascii_digit()
}

/// What a token leaves for the one after it.
#[derive(Default)]
struct Before {
    newline: bool,
    /// Whether a `/` starts a regular expression, and a `{` an object.
    regex: bool,
    object: bool,
    dot: bool,
    arrow: bool,
    /// Right after `export default`, or an `async` that starts a value or follows it.
    export: bool,
    async_value: bool,
    async_export: bool,
    /// A word that matters to the next token.
    word: String,
}

struct Scan {
    src: Vec<char>,
    at: usize,
    out: String,
    /// The last token, and the end of what was written since the last space.
    last: Option<(Kind, String)>,
    tail: String,
    space: Space,
    before: Before,
    open: Vec<Open>,
    /// The `?` whose `:` is awaited, for each open bracket.
    choices: Vec<usize>,
    /// How deep the functions and classes that are values start.
    functions: Vec<usize>,
    module: Module,
}

pub fn minify(src: &str) -> String {
    let scan = Scan {
        src: src.chars().collect(),
        at: 0,
        out: String::with_capacity(src.len()),
        last: None,
        tail: String::new(),
        space: Space::None,
        before: Before {
            regex: true,
            ..Default::default()
        },
        open: vec![],
        choices: vec![0],
        functions: vec![],
        module: Module::None,
    };
    scan.run().unwrap_or_else(|| src.to_owned())
}

impl Scan {
    /// The character so far from here, or a zero past the end.
    fn peek(&self, by: usize) -> char {
        self.char(self.at + by)
    }

    fn char(&self, at: usize) -> char {
        self.src.get(at).copied().unwrap_or('\0')
    }

    fn is(&self, text: &str) -> bool {
        text.chars().enumerate().all(|(by, c)| self.peek(by) == c)
    }

    fn word_at(&self, at: usize) -> bool {
        starts_word(self.char(at)) || (self.char(at) == '\\' && self.char(at + 1) == 'u')
    }

    /// Writes what is between here and there, and what has to part it from the last token.
    fn write(&mut self, kind: Kind, end: usize) {
        let text = self.src[self.at..end].iter().collect::<String>();
        let between = self.last.as_ref().and_then(|(own, last)| {
            let needed = parted(*own, last, &self.tail, kind, &text);
            match self.space {
                Space::None => None,
                Space::Plain => needed.then_some(' '),
                Space::Line => (needed || !joins(*own, last, kind, &text)).then_some('\n'),
            }
        });
        if let Some(between) = between {
            self.out.push(between);
            self.tail.clear();
        }
        self.out.push_str(&text);
        self.tail.push_str(&text);
        let extra = self.tail.chars().count().saturating_sub(3);
        self.tail = self.tail.chars().skip(extra).collect();
        self.last = Some((kind, text));
        self.space = Space::None;
        self.at = end;
    }

    fn token(&mut self, kind: Kind, end: usize, regex: bool, object: bool) {
        self.write(kind, end);
        self.before = Before {
            regex,
            object,
            ..Default::default()
        };
        if self.open.is_empty() {
            self.module = Module::None;
        }
    }

    fn push(&mut self, open: Open) {
        self.open.push(open);
        self.choices.push(0);
    }

    fn run(mut self) -> Option<String> {
        if self.is("#!") {
            let end = self.line_end(2);
            self.write(Kind::LineComment, end);
        }
        while self.at < self.src.len() {
            let c = self.peek(0);
            let next = self.peek(1);
            if space(c) {
                if self.space == Space::None {
                    self.space = Space::Plain;
                }
                self.at += 1;
            } else if ends_line(c) {
                self.space = Space::Line;
                self.before.newline = true;
                self.at += 1;
            } else if c == '/' {
                self.slash(next)?;
            } else if matches!(c, '"' | '\'') {
                let end = string_end(&self.src, self.at, c)?;
                let from =
                    self.open.is_empty() && matches!(self.module, Module::Import | Module::From);
                let alias = self.open.is_empty() && self.module == Module::As;
                self.token(Kind::Text, end, from, false);
                if alias {
                    self.module = Module::ExpectFrom;
                }
            } else if c == '`' {
                self.template()?;
            } else if c.is_ascii_digit() || (c == '.' && next.is_ascii_digit()) {
                let end = self.number_end();
                self.token(Kind::Number, end, false, false);
            } else if c == '#' && self.word_at(self.at + 1) {
                let end = self.word_end(self.at + 1);
                self.token(Kind::Private, end, false, false);
            } else if self.word_at(self.at) {
                self.word();
            } else if matches!(c, '(' | '[' | '{') {
                self.opens(c);
            } else if matches!(c, ')' | ']' | '}') {
                self.closes(c)?;
            } else {
                self.sign();
            }
        }
        self.open.is_empty().then_some(self.out)
    }

    /// Where the line that a comment is on ends.
    fn line_end(&self, by: usize) -> usize {
        let rest = self.src.iter().skip(self.at + by);
        self.at + by + rest.take_while(|c| !ends_line(**c)).count()
    }

    fn word_end(&self, mut at: usize) -> usize {
        while at < self.src.len() {
            if self.char(at) == '\\' && self.char(at + 1) == 'u' {
                at = if self.char(at + 2) == '{' {
                    let close = self.src.iter().skip(at + 3).position(|c| *c == '}');
                    close.map_or(at + 2, |by| at + 3 + by + 1)
                } else {
                    self.src.len().min(at + 6)
                };
            } else if in_word(self.char(at)) {
                at += 1;
            } else {
                break;
            }
        }
        at
    }

    fn number_end(&self) -> usize {
        let c = self.peek(0);
        let radix = c == '0' && matches!(self.peek(1), 'x' | 'X' | 'b' | 'B' | 'o' | 'O');
        let (mut dot, mut power) = (c == '.', false);
        let mut at = self.at + if radix { 2 } else { 1 };
        loop {
            let c = self.char(at);
            if c == '.' && !dot && !radix && !power && !starts_word(self.char(at + 1)) {
                dot = true;
            } else if !in_word(c) {
                return at;
            } else if !radix && matches!(c, 'e' | 'E') {
                power = true;
                if matches!(self.char(at + 1), '+' | '-') && self.char(at + 2).is_ascii_digit() {
                    at += 2;
                }
            }
            at += 1;
        }
    }

    fn regex_end(&self) -> Option<usize> {
        let (mut at, mut class) = (self.at + 1, false);
        while at < self.src.len() {
            match self.char(at) {
                '\\' if at + 1 >= self.src.len() || ends_line(self.char(at + 1)) => return None,
                '\\' => at += 1,
                c if ends_line(c) => return None,
                '[' => class = true,
                ']' => class = false,
                '/' if !class => {
                    let flags = self.src.iter().skip(at + 1).take_while(|c| in_word(**c));
                    return Some(at + 1 + flags.count());
                }
                _ => {}
            }
            at += 1;
        }
        None
    }

    /// A comment, a regular expression or a division.
    fn slash(&mut self, next: char) -> Option<()> {
        if next == '/' {
            let end = self.line_end(2);
            if self.is("//# sourceMappingURL=") || self.is("//# sourceURL=") {
                let line = &self.src[self.at..end];
                let kept = line.iter().rposition(|c| !space(*c)).map_or(0, |by| by + 1);
                self.write(Kind::LineComment, self.at + kept);
            }
            self.at = end;
            return Some(());
        }
        if next == '*' {
            let keep = self.peek(2) == '!'
                || self.is("/*# sourceMappingURL=")
                || self.is("/*# sourceURL=");
            let inside = &self.src[self.at + 2..];
            let length = inside.windows(2).position(|own| own == ['*', '/'])?;
            let line = inside[..length].iter().any(|c| ends_line(*c));
            let end = self.at + 2 + length + 2;
            if keep {
                self.write(Kind::Comment, end);
            } else if line {
                self.space = Space::Line;
            } else if self.space == Space::None {
                self.space = Space::Plain;
            }
            self.before.newline |= line;
            self.at = end;
            return Some(());
        }
        if self.before.regex {
            let end = self.regex_end()?;
            self.token(Kind::Regex, end, false, false);
            return Some(());
        }
        let end = self.at + if next == '=' { 2 } else { 1 };
        self.token(Kind::Sign, end, true, true);
        Some(())
    }

    /// From a "`", or from the `}` that ends what a template holds.
    fn template(&mut self) -> Option<()> {
        let mut at = self.at + 1;
        while at < self.src.len() {
            match self.char(at) {
                '\\' => at += 1,
                '`' => {
                    self.token(Kind::Template, at + 1, false, false);
                    return Some(());
                }
                '$' if self.char(at + 1) == '{' => {
                    self.token(Kind::Template, at + 2, true, true);
                    self.push(Open::Template);
                    return Some(());
                }
                _ => {}
            }
            at += 1;
        }
        None
    }

    fn word(&mut self) {
        let end = self.word_end(self.at);
        let word = self.src[self.at..end].iter().collect::<String>();
        let was = std::mem::take(&mut self.before);
        let top = self.open.is_empty();
        let module = if top { self.module } else { Module::None };
        self.token(Kind::Word, end, false, false);
        if was.dot {
            return;
        }
        if module == Module::As {
            self.module = Module::ExpectFrom;
            return;
        }
        let ended = was.newline && matches!(was.word.as_str(), "return" | "yield");
        let value = (was.object && !ended) || was.arrow;
        let is = |own: &str| word == own;
        let function = (is("function") && !(was.async_export && !was.newline))
            && (value || (was.async_value && !was.newline))
            || is("class") && value;
        let own = &mut self.before;
        if !was.newline && matches!(was.word.as_str(), "break" | "continue") {
            own.regex = true;
        } else if is("break") || is("continue") {
            own.regex = true;
            own.word = word.clone();
        } else if function && !was.export {
            self.functions.push(self.open.len());
        } else if is("async") {
            own.async_value = value && !was.export;
            own.async_export = was.export;
        } else if is("default") {
            own.export = was.word == "export";
            (own.regex, own.object) = (true, true);
            own.word = word.clone();
        } else if is("export") {
            own.word = word.clone();
        } else if is("of")
            && !was.regex
            && self.open.last() == Some(&Open::For)
            && !matches!(was.word.as_str(), "let" | "const" | "var")
        {
            (own.regex, own.object) = (true, true);
        } else if among(REGEX_WORDS, &word) {
            own.regex = true;
            own.object = !matches!(word.as_str(), "else" | "do" | "debugger");
            if is("await") && was.word == "for" {
                own.word = was.word;
            } else if is("return") || is("yield") {
                own.word = word.clone();
            }
        } else {
            own.object = matches!(word.as_str(), "const" | "let" | "var");
            if matches!(word.as_str(), "if" | "while" | "for" | "with") {
                own.word = word.clone();
            }
        }
        if !top {
            return;
        }
        self.module = match (word.as_str(), module) {
            ("import", _) => Module::Import,
            ("export", _) => Module::Export,
            (_, Module::Import) => Module::Clause,
            ("from", Module::Clause | Module::ExpectFrom) => Module::From,
            ("as", Module::Clause) => Module::As,
            (_, Module::Clause) => Module::Clause,
            _ => self.module,
        };
    }

    fn opens(&mut self, c: char) {
        let was = std::mem::take(&mut self.before);
        let clause = c == '{'
            && self.open.is_empty()
            && matches!(
                self.module,
                Module::Import | Module::Export | Module::Clause
            );
        let open = match c {
            '(' => match was.word.as_str() {
                "for" => Open::For,
                "if" | "while" | "with" => Open::Condition,
                _ => Open::Paren,
            },
            '[' => Open::Bracket,
            _ if self
                .functions
                .pop_if(|own| *own == self.open.len())
                .is_some() =>
            {
                Open::Function
            }
            _ => {
                let ended = was.newline && matches!(was.word.as_str(), "return" | "yield");
                if was.object && !ended {
                    Open::Object
                } else {
                    Open::Block
                }
            }
        };
        self.token(Kind::Sign, self.at + 1, true, c != '{');
        if clause {
            self.module = Module::Clause;
        }
        self.push(open);
    }

    fn closes(&mut self, c: char) -> Option<()> {
        let depth = self.open.len();
        self.functions.retain(|own| *own < depth);
        let open = self.open.pop()?;
        let matches = match c {
            ')' => matches!(
                open,
                Open::Paren | Open::Condition | Open::For | Open::ForRest
            ),
            ']' => open == Open::Bracket,
            _ => matches!(
                open,
                Open::Block | Open::Object | Open::Function | Open::Template
            ),
        };
        if !matches {
            return None;
        }
        if self.choices.len() > 1 {
            self.choices.pop();
        }
        if open == Open::Template {
            return self.template();
        }
        let clause = c == '}' && self.open.is_empty() && self.module == Module::Clause;
        let regex = matches!(
            open,
            Open::Condition | Open::For | Open::ForRest | Open::Block
        );
        self.token(Kind::Sign, self.at + 1, regex, false);
        if clause {
            self.module = Module::ExpectFrom;
        }
        Some(())
    }

    fn sign(&mut self) {
        let part = |length: usize| {
            let end = self.src.len().min(self.at + length);
            self.src[self.at..end].iter().collect::<String>()
        };
        let (two, three) = (part(2), part(3));
        let text = if part(4) == ">>>=" {
            part(4)
        } else if three == "..." || among(THREE, &three) {
            three
        } else if matches!(two.as_str(), "=>" | "++" | "--")
            || among(TWO, &two)
            || (two == "?." && !self.peek(2).is_ascii_digit())
        {
            two
        } else {
            part(1)
        };
        let end = self.at + text.chars().count();
        let module = if self.open.is_empty() {
            self.module
        } else {
            Module::None
        };
        if matches!(text.as_str(), "," | ";" | ":") {
            let depth = self.open.len();
            while self.functions.pop_if(|own| *own == depth).is_some() {}
        }
        match text.as_str() {
            "." | "?." => {
                self.token(Kind::Sign, end, text == "?.", false);
                self.before.dot = true;
            }
            "++" | "--" => {
                let prefix = self.before.regex || self.before.newline;
                self.token(Kind::Sign, end, prefix, prefix);
            }
            ";" => {
                if let Some(own) = self.open.last_mut().filter(|own| **own == Open::For) {
                    *own = Open::ForRest;
                }
                self.token(Kind::Sign, end, true, false);
            }
            "=>" => {
                self.token(Kind::Sign, end, true, false);
                self.before.arrow = true;
            }
            ":" => {
                let choice = self.choices.last_mut().filter(|own| **own > 0);
                let object = match choice {
                    Some(own) => {
                        *own -= 1;
                        true
                    }
                    None => self.open.last() == Some(&Open::Object),
                };
                self.token(Kind::Sign, end, true, object);
            }
            _ => {
                if let Some(own) = self.choices.last_mut().filter(|_| text == "?") {
                    *own += 1;
                }
                self.token(Kind::Sign, end, true, true);
            }
        }
        let list =
            text == "*" && matches!(module, Module::Import | Module::Export | Module::Clause);
        if list || (text == "," && module == Module::Clause) {
            self.module = Module::Clause;
        }
    }
}

/// Where a string ends, past its quote, or nothing when its line ends first.
pub fn string_end(src: &[char], from: usize, quote: char) -> Option<usize> {
    let mut at = from + 1;
    while at < src.len() {
        match src[at] {
            '\\' if src.get(at + 1..at + 3) == Some(&['\r', '\n']) => at += 3,
            '\\' => at += 2,
            c if c == quote => return Some(at + 1),
            '\n' | '\r' => return None,
            _ => at += 1,
        }
    }
    None
}

/// Whether two tokens would read as something else without a space.
fn parted(kind: Kind, last: &str, tail: &str, next_kind: Kind, next: &str) -> bool {
    let word = |own| matches!(own, Kind::Word | Kind::Number | Kind::Private);
    if (word(kind) || kind == Kind::Regex) && word(next_kind) {
        return true;
    }
    match (last.chars().next_back(), next.chars().next()) {
        (_, Some('.')) if kind == Kind::Number || matches!(last, "?" | ".") => true,
        (Some('+'), Some('+')) | (Some('-'), Some('-')) => true,
        (Some('/'), Some('/' | '*')) if kind != Kind::Comment => true,
        (Some('<'), _) if next == "!" => true,
        (_, Some('-')) if tail.ends_with("<!") => true,
        (_, Some('>')) if tail.ends_with("--") => true,
        _ => false,
    }
}

/// Whether the line break between two tokens can go: a statement can not end there.
fn joins(kind: Kind, last: &str, next_kind: Kind, next: &str) -> bool {
    let after = [OPEN_AFTER, TWO, THREE].iter().any(|own| among(own, last));
    kind != Kind::LineComment
        && next_kind != Kind::LineComment
        && !matches!(next, "++" | "--")
        && (after
            || (kind == Kind::Template && last.ends_with("${"))
            || among(OPEN_BEFORE, next)
            || (next_kind == Kind::Template && next.starts_with('}')))
}

#[cfg(test)]
mod tests {
    use super::minify;

    #[test]
    fn a_script_keeps_what_it_does() {
        for (src, small) in [
            ("a = 1 // one\nb = 2\n", "a=1\nb=2"),
            ("return\n/x y/.test(z)", "return\n/x y/.test(z)"),
            ("a + +b - --c", "a+ +b- --c"),
            ("if (a) /b c/.d()", "if(a)/b c/.d()"),
            ("x = a / b / c", "x=a/b/c"),
            ("`a ${ b + `c ${ d }` } e`", "`a ${b+`c ${d}`} e`"),
            ("/*! kept */ let a = 1", "/*! kept */let a=1"),
            (
                "import { a as b } from './c.js'\nd()",
                "import{a as b}from'./c.js'\nd()",
            ),
            ("1 .toString()", "1 .toString()"),
            ("a\n++b", "a\n++b"),
            // What is cut stays as it is.
            ("a = 'b\n", "a = 'b\n"),
            ("f( [ )", "f( [ )"),
            ("/* a", "/* a"),
        ] {
            assert_eq!(minify(src), small);
        }
    }
}
