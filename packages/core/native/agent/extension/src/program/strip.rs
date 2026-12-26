//! Makes a program ready to run: TypeScript-only syntax is blanked out in place, so lines and
//! columns stay those the model wrote, and the last expression becomes the result.
use oxc_allocator::Allocator;
use oxc_ast::ast::*;
use oxc_ast_visit::{Visit, walk};
use oxc_parser::{ParseOptions, Parser};
use oxc_semantic::SemanticBuilder;
use oxc_span::{GetSpan, SourceType, Span};
use oxc_syntax::scope::ScopeFlags;
use std::collections::HashMap;

/// The global `import` becomes, as long as the word it replaces.
pub const LOAD: &str = "$impt$";

pub struct Failure {
    pub kind: &'static str,
    pub message: String,
    pub at: usize,
}

/// What the program did at a place the engine names in a failure.
enum Doing {
    Called(String),
    Read(String),
}

pub struct Program {
    pub code: String,
    /// By where the engine places them, with where they start.
    known: HashMap<(u32, u32), ((u32, u32), Doing)>,
    names: Vec<(String, (u32, u32))>,
    /// Text put in front of the result: its line, column and length.
    moved: Option<(u32, u32, u32)>,
}

impl Program {
    /// Where a failure is in the code the model wrote.
    pub fn place(&self, line: u32, column: u32) -> (u32, u32) {
        let own = (line, self.column(line, column));
        self.known.get(&own).map_or(own, |(start, _)| *start)
    }

    /// The engine's message, with the name it is about, and the place when the engine has a wrong one.
    pub fn clarify(&self, header: &str, line: u32, column: u32) -> Option<(String, (u32, u32))> {
        if let Some(name) = header
            .strip_prefix("ReferenceError: ")
            .and_then(|own| own.strip_suffix(" is not defined"))
        {
            let from = (line, self.column(line, column));
            let mut uses = self.names.iter().filter(|(own, _)| own == name);
            let found = uses
                .clone()
                .find(|(_, at)| *at >= from)
                .or_else(|| uses.next())?;
            return Some((header.to_owned(), found.1));
        }
        let (start, doing) = self.known.get(&(line, self.column(line, column)))?;
        let message = match doing {
            Doing::Called(name) if header.ends_with("not a callable function") => {
                format!("TypeError: {name} is not a function")
            }
            Doing::Read(name)
                if header.ends_with("cannot convert 'null' or 'undefined' to object") =>
            {
                format!("TypeError: Cannot read properties of null or undefined (reading '{name}')")
            }
            _ => return None,
        };
        Some((message, *start))
    }

    /// The column a position had before the result was marked.
    fn column(&self, line: u32, column: u32) -> u32 {
        match self.moved {
            Some((own, from, length)) if own == line && column >= from + length => column - length,
            Some((own, from, _)) if own == line && column > from => from,
            _ => column,
        }
    }
}

/// The line and column of a byte offset, both from one.
pub fn place(code: &str, at: usize) -> (u32, u32) {
    let before = code.get(..at).unwrap_or(code);
    let line = before.matches('\n').count() + 1;
    let column = before.rsplit('\n').next().unwrap_or("").chars().count() + 1;
    (line as u32, column as u32)
}

/// The start of every line, to place many offsets.
struct Lines<'s> {
    code: &'s str,
    starts: Vec<usize>,
}

impl Lines<'_> {
    fn place(&self, at: usize) -> (u32, u32) {
        let line = self.starts.partition_point(|start| *start <= at);
        let start = self
            .starts
            .get(line.saturating_sub(1))
            .copied()
            .unwrap_or(0);
        let before = self.code.get(start..at).unwrap_or("");
        (line as u32, before.chars().count() as u32 + 1)
    }
}

struct Strip<'s> {
    code: &'s str,
    lines: Lines<'s>,
    known: HashMap<(u32, u32), ((u32, u32), Doing)>,
    names: Vec<(String, (u32, u32))>,
    edits: Vec<(usize, usize, String)>,
    refused: Option<Failure>,
}

impl Strip<'_> {
    fn text(&self, from: usize, to: usize) -> &str {
        self.code.get(from..to).unwrap_or("")
    }
    fn called(&mut self, whole: Span, callee: Span) {
        let end = callee.end as usize;
        let open = self
            .text(end, whole.end as usize)
            .find('(')
            .map_or(end, |at| end + at);
        let mut name = self.text(callee.start as usize, end).to_owned();
        if name.len() > 80 || name.contains('\n') {
            name = "This".into();
        }
        let start = self.lines.place(whole.start as usize);
        self.known
            .insert(self.lines.place(open), (start, Doing::Called(name)));
    }
    fn read(&mut self, whole: Span, property: Span) {
        let name = self
            .text(property.start as usize, property.end as usize)
            .trim_matches(['"', '\'']);
        let doing = Doing::Read(name.to_owned());
        let start = self.lines.place(whole.start as usize);
        self.known
            .insert(self.lines.place(property.start as usize), (start, doing));
    }
    fn blank(&mut self, from: usize, to: usize) {
        let empty = self
            .text(from, to)
            .chars()
            .map(|letter| if letter == '\n' { '\n' } else { ' ' })
            .collect();
        self.edits.push((from, to, empty));
    }
    fn span(&mut self, span: Span) {
        self.blank(span.start as usize, span.end as usize);
    }
    /// Blanks a whole statement or member. Whatever was before it stays apart from what follows.
    fn drop(&mut self, span: Span) {
        self.span(span);
        if let Some((_, _, text)) = self.edits.last_mut() {
            text.replace_range(..1, ";");
        }
    }
    fn refuse(&mut self, kind: &'static str, message: &str, span: Span) {
        if self.refused.is_none() {
            self.refused = Some(Failure {
                kind,
                message: message.to_owned(),
                at: span.start as usize,
            });
        }
    }
    /// The mark (`?` or `!`) after a name.
    fn mark(&mut self, mark: char, from: usize, to: usize) {
        if let Some(at) = self.text(from, to).find(mark) {
            self.blank(from + at, from + at + 1);
        }
    }
    fn words(&mut self, from: usize, to: usize, only: &[&str]) {
        let text = self.text(from, to).to_owned();
        let mut start = None;
        for (at, letter) in text.char_indices().chain([(text.len(), ' ')]) {
            if letter.is_ascii_alphabetic() {
                start.get_or_insert(at);
                continue;
            }
            let Some(begin) = start.take() else { continue };
            if text.get(begin..at).is_some_and(|word| only.contains(&word)) {
                if begin == 0 && only.contains(&"readonly") {
                    self.drop(Span::new((from + begin) as u32, (from + at) as u32));
                } else {
                    self.blank(from + begin, from + at);
                }
            }
        }
    }
    fn import(&mut self, it: &ImportDeclaration<'_>) {
        if it.import_kind.is_type() {
            return self.drop(it.span);
        }
        let module = format!(
            "(await {LOAD}({}))",
            self.text(it.source.span.start as usize, it.source.span.end as usize)
        );
        let listed = it.specifiers.iter().flatten();
        let mut made = String::new();
        for item in listed {
            let text = match item {
                ImportDeclarationSpecifier::ImportSpecifier(own) if own.import_kind.is_type() => {
                    continue;
                }
                ImportDeclarationSpecifier::ImportSpecifier(own) => format!(
                    "const {{ {}: {} }} = {module};",
                    serde_json::Value::from(own.imported.name().as_str()),
                    own.local.name
                ),
                ImportDeclarationSpecifier::ImportDefaultSpecifier(own) => {
                    format!("const {} = {module};", own.local.name)
                }
                ImportDeclarationSpecifier::ImportNamespaceSpecifier(own) => {
                    format!("const {} = {module};", own.local.name)
                }
            };
            made.push_str(&text);
        }
        if made.is_empty() {
            made = format!("{module};");
        }
        let lines = self
            .text(it.span.start as usize, it.span.end as usize)
            .matches('\n')
            .count();
        made.push_str(&"\n".repeat(lines));
        self.edits
            .push((it.span.start as usize, it.span.end as usize, made));
    }
}

const MODIFIERS: [&str; 7] = [
    "public",
    "private",
    "protected",
    "readonly",
    "override",
    "declare",
    "abstract",
];
const EXPORTS: &str = "Exports aren't available. Return the result instead.";

impl<'a> Visit<'a> for Strip<'_> {
    fn visit_statement(&mut self, it: &Statement<'a>) {
        match it {
            Statement::TSTypeAliasDeclaration(_)
            | Statement::TSInterfaceDeclaration(_)
            | Statement::TSGlobalDeclaration(_) => self.drop(it.span()),
            Statement::VariableDeclaration(own) if own.declare => self.drop(own.span),
            Statement::ClassDeclaration(own) if own.declare => self.drop(own.span),
            Statement::FunctionDeclaration(own) if own.declare || own.body.is_none() => {
                self.drop(own.span)
            }
            Statement::TSEnumDeclaration(own) if own.declare => self.drop(own.span),
            Statement::TSExternalModuleDeclaration(own) if own.declare || own.body.is_none() => {
                self.drop(own.span)
            }
            Statement::TSNamespaceDeclaration(own) if own.declare => self.drop(own.span),
            Statement::TSEnumDeclaration(_) => self.refuse(
                "UnsupportedSyntax",
                "TypeScript enums are not supported. Use a plain object instead.",
                it.span(),
            ),
            Statement::TSExternalModuleDeclaration(_) | Statement::TSNamespaceDeclaration(_) => {
                self.refuse(
                    "UnsupportedSyntax",
                    "TypeScript namespaces with runtime values are not supported.",
                    it.span(),
                )
            }
            Statement::TSImportEqualsDeclaration(_) => self.refuse(
                "UnsupportedSyntax",
                "TypeScript 'import =' declarations are not supported.",
                it.span(),
            ),
            Statement::ImportDeclaration(own) => self.import(own),
            _ if it.is_module_declaration() => self.refuse("ParseError", EXPORTS, it.span()),
            _ => walk::walk_statement(self, it),
        }
    }
    fn visit_import_expression(&mut self, it: &ImportExpression<'a>) {
        let start = it.span.start as usize;
        self.edits
            .push((start, start + LOAD.len(), LOAD.to_owned()));
        walk::walk_import_expression(self, it);
    }
    fn visit_call_expression(&mut self, it: &CallExpression<'a>) {
        self.called(it.span, it.callee.span());
        walk::walk_call_expression(self, it);
    }
    fn visit_new_expression(&mut self, it: &NewExpression<'a>) {
        self.called(it.span, it.callee.span());
        walk::walk_new_expression(self, it);
    }
    fn visit_static_member_expression(&mut self, it: &StaticMemberExpression<'a>) {
        self.read(it.span, it.property.span);
        walk::walk_static_member_expression(self, it);
    }
    fn visit_computed_member_expression(&mut self, it: &ComputedMemberExpression<'a>) {
        self.read(it.span, it.expression.span());
        walk::walk_computed_member_expression(self, it);
    }
    fn visit_identifier_reference(&mut self, it: &IdentifierReference<'a>) {
        let at = self.lines.place(it.span.start as usize);
        self.names.push((it.name.to_string(), at));
    }
    fn visit_decorator(&mut self, it: &Decorator<'a>) {
        self.refuse(
            "UnsupportedSyntax",
            "Decorators are not supported.",
            it.span,
        );
    }
    fn visit_ts_type_annotation(&mut self, it: &TSTypeAnnotation<'a>) {
        let end = it.span.end as usize;
        let start = it.span.start as usize;
        let from = if self.text(start, end).starts_with(':') {
            start
        } else {
            self.text(0, start).rfind(':').unwrap_or(start)
        };
        self.blank(from, end);
    }
    fn visit_ts_type_parameter_declaration(&mut self, it: &TSTypeParameterDeclaration<'a>) {
        self.span(it.span);
    }
    fn visit_ts_type_parameter_instantiation(&mut self, it: &TSTypeParameterInstantiation<'a>) {
        self.span(it.span);
    }
    fn visit_ts_this_parameter(&mut self, it: &TSThisParameter<'a>) {
        let end = it.span.end as usize;
        let rest = self.text(end, self.code.len());
        let comma = rest.len() - rest.trim_start().len();
        let more = if rest.trim_start().starts_with(',') {
            comma + 1
        } else {
            0
        };
        self.blank(it.span.start as usize, end + more);
    }
    fn visit_ts_as_expression(&mut self, it: &TSAsExpression<'a>) {
        self.blank(it.expression.span().end as usize, it.span.end as usize);
        self.visit_expression(&it.expression);
    }
    fn visit_ts_satisfies_expression(&mut self, it: &TSSatisfiesExpression<'a>) {
        self.blank(it.expression.span().end as usize, it.span.end as usize);
        self.visit_expression(&it.expression);
    }
    fn visit_ts_non_null_expression(&mut self, it: &TSNonNullExpression<'a>) {
        self.blank(it.expression.span().end as usize, it.span.end as usize);
        self.visit_expression(&it.expression);
    }
    fn visit_ts_type_assertion(&mut self, it: &TSTypeAssertion<'a>) {
        self.blank(it.span.start as usize, it.expression.span().start as usize);
        self.visit_expression(&it.expression);
    }
    fn visit_formal_parameter(&mut self, it: &FormalParameter<'a>) {
        if it.accessibility.is_some() || it.readonly || it.r#override {
            self.refuse(
                "UnsupportedSyntax",
                "TypeScript parameter properties are not supported. Declare and assign the field in the constructor instead.",
                it.span,
            );
        }
        if it.optional {
            let from = it.pattern.span().end as usize;
            let to = it
                .type_annotation
                .as_ref()
                .map_or(it.span.end, |own| own.span.start) as usize;
            self.mark('?', from, to.max(from + 1));
        }
        walk::walk_formal_parameter(self, it);
    }
    fn visit_variable_declarator(&mut self, it: &VariableDeclarator<'a>) {
        if it.definite {
            self.mark('!', it.id.span().end as usize, it.span.end as usize);
        }
        walk::walk_variable_declarator(self, it);
    }
    fn visit_class(&mut self, it: &Class<'a>) {
        if it.r#abstract {
            self.words(
                it.span.start as usize,
                it.body.span.start as usize,
                &["abstract"],
            );
        }
        if let Some(first) = it.implements.first() {
            let start = self.text(0, first.span.start as usize).rfind("implements");
            self.blank(
                start.unwrap_or(first.span.start as usize),
                it.body.span.start as usize,
            );
        }
        walk::walk_class(self, it);
    }
    fn visit_ts_class_implements(&mut self, _: &TSClassImplements<'a>) {}
    fn visit_ts_index_signature(&mut self, it: &TSIndexSignature<'a>) {
        self.drop(it.span);
    }
    fn visit_property_definition(&mut self, it: &PropertyDefinition<'a>) {
        if it.declare || it.r#type == PropertyDefinitionType::TSAbstractPropertyDefinition {
            return self.drop(it.span);
        }
        let key = it.key.span();
        self.words(it.span.start as usize, key.start as usize, &MODIFIERS);
        if it.optional || it.definite {
            let to = it
                .type_annotation
                .as_ref()
                .map_or(it.span.end, |own| own.span.start) as usize;
            self.mark(
                if it.optional { '?' } else { '!' },
                key.end as usize,
                to.max(key.end as usize + 1),
            );
        }
        walk::walk_property_definition(self, it);
    }
    fn visit_method_definition(&mut self, it: &MethodDefinition<'a>) {
        if it.value.body.is_none() {
            return self.drop(it.span);
        }
        let key = it.key.span();
        self.words(it.span.start as usize, key.start as usize, &MODIFIERS);
        if it.optional {
            self.mark('?', key.end as usize, it.value.span.end as usize);
        }
        walk::walk_method_definition(self, it);
    }
    fn visit_function(&mut self, it: &Function<'a>, flags: ScopeFlags) {
        walk::walk_function(self, it, flags);
    }
}

pub fn prepare(code: &str) -> Result<Program, Failure> {
    let allocator = Allocator::default();
    let options = ParseOptions {
        allow_return_outside_function: true,
        ..ParseOptions::default()
    };
    let parsed = Parser::new(&allocator, code, SourceType::ts().with_module(true))
        .with_options(options)
        .parse();
    let checked;
    let mut wrong = parsed.diagnostics.iter().next();
    if wrong.is_none() {
        checked = SemanticBuilder::new()
            .with_check_syntax_error(true)
            .build(&parsed.program)
            .diagnostics;
        wrong = checked.iter().next();
    }
    if let Some(wrong) = wrong {
        let mut message = wrong.message.trim_end_matches('.').to_owned();
        // A name declared twice is wrong where it comes again.
        let label = if message.ends_with("already been declared") {
            wrong.labels.last()
        } else {
            wrong.labels.first()
        };
        let at = label.map_or(0, |label| label.offset() as usize);
        if message == "Unexpected token" {
            let rest = code.get(at..).unwrap_or("");
            let word = |own: &char| own.is_alphanumeric() || matches!(own, '_' | '$');
            let size = rest.chars().take_while(word).count().max(1);
            let token = rest.chars().take(size).collect::<String>();
            message.push_str(&match token.trim() {
                "" => " at the end of the program or line".to_owned(),
                token => format!(" '{token}'"),
            });
        }
        return Err(Failure {
            kind: "ParseError",
            message: format!("{message}. Code must be plain JavaScript written as a program body."),
            at,
        });
    }
    let mut strip = Strip {
        code,
        lines: Lines {
            code,
            starts: std::iter::once(0)
                .chain(code.match_indices('\n').map(|(at, _)| at + 1))
                .collect(),
        },
        known: HashMap::new(),
        names: Vec::new(),
        edits: Vec::new(),
        refused: None,
    };
    strip.visit_program(&parsed.program);
    if let Some(refused) = strip.refused {
        return Err(refused);
    }
    let last = parsed
        .program
        .body
        .iter()
        .rev()
        .find(|item| !matches!(item, Statement::EmptyStatement(_)));
    let result = match last {
        Some(Statement::ExpressionStatement(own)) => Some(own.expression.span()),
        Some(_) => None,
        None => parsed
            .program
            .directives
            .last()
            .map(|own| own.expression.span),
    };
    let mut edits = strip.edits;
    let mut moved = None;
    if let Some(span) = result {
        let start = span.start as usize;
        let (line, column) = place(code, start);
        let mark = "return (";
        moved = Some((line, column, mark.len() as u32));
        edits.push((start, start, mark.to_owned()));
        edits.push((span.end as usize, span.end as usize, ")".to_owned()));
    }
    // An outer edit covers those inside it.
    edits.sort_by_key(|(from, to, _)| (*from, *from != *to, std::cmp::Reverse(*to)));
    let mut made = String::with_capacity(code.len() + 16);
    let mut done = 0;
    for (from, to, text) in edits {
        if from < done {
            continue;
        }
        made.push_str(code.get(done..from).unwrap_or(""));
        made.push_str(&text);
        done = to;
    }
    made.push_str(code.get(done..).unwrap_or(""));
    Ok(Program {
        code: made,
        known: strip.known,
        names: strip.names,
        moved,
    })
}
