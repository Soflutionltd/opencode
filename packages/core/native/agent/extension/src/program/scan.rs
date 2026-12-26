//! Finds what a program calls without running it, so that it can be approved beforehand. Its tools
//! must be written out. Follows `packages/codemode/src/codemode/scan.ts`.
use super::strip::{Failure, place};
use oxc_allocator::Allocator;
use oxc_ast::{AstKind, ast::Expression};
use oxc_parser::{ParseOptions, Parser};
use oxc_semantic::{NodeId, Semantic, SemanticBuilder};
use oxc_span::{GetSpan, SourceType};

pub struct Found {
    /// The paths of the tools, in the order they are written.
    pub tools: Vec<String>,
    /// Whether it can make requests.
    pub fetch: bool,
}

/// The place of each use of a name the program does not declare.
fn uses(semantic: &Semantic<'_>, name: &str) -> Vec<NodeId> {
    let scoping = semantic.scoping();
    let all = scoping.root_unresolved_references();
    let own = all.iter().filter(|(own, _)| own.as_str() == name);
    let own = own.flat_map(|(_, list)| list.iter());
    let own = own.map(|id| scoping.get_reference(*id));
    let mut own = own
        .filter(|own| own.is_value())
        .map(|own| own.node_id())
        .collect::<Vec<_>>();
    own.sort_by_key(|id| semantic.nodes().kind(*id).span().start);
    own
}

/// The path of the tool called where `tools` is written.
fn called(semantic: &Semantic<'_>, start: NodeId) -> Result<String, (usize, &'static str)> {
    let nodes = semantic.nodes();
    let (mut own, mut path) = (start, Vec::new());
    loop {
        let (inner, parent) = (nodes.kind(own).span(), nodes.parent_id(own));
        match nodes.kind(parent) {
            AstKind::ChainExpression(_)
            | AstKind::ParenthesizedExpression(_)
            | AstKind::TSNonNullExpression(_)
            | AstKind::TSAsExpression(_)
            | AstKind::TSSatisfiesExpression(_) => {}
            AstKind::StaticMemberExpression(member) if member.object.span() == inner => {
                path.push(member.property.name.to_string());
            }
            AstKind::ComputedMemberExpression(member) if member.object.span() == inner => {
                let Expression::StringLiteral(name) = &member.expression else {
                    return Err((
                        member.expression.span().start as usize,
                        "Automation code must reference tools statically (e.g. tools.slack.read_thread), not with dynamic bracket expressions.",
                    ));
                };
                path.push(name.value.display().to_string());
            }
            AstKind::CallExpression(call) if call.callee.span() == inner && !path.is_empty() => {
                return Ok(path.join("."));
            }
            _ => {
                return Err((
                    inner.start as usize,
                    "Automation code must call tools directly as tools.<name>(...), not alias or pass the tools object.",
                ));
            }
        }
        own = parent;
    }
}

/// `code` must be known to be readable.
pub fn scan(code: &str) -> Result<Found, Failure> {
    let allocator = Allocator::default();
    let options = ParseOptions {
        allow_return_outside_function: true,
        ..ParseOptions::default()
    };
    let parsed = Parser::new(&allocator, code, SourceType::ts().with_module(true))
        .with_options(options)
        .parse();
    let built = SemanticBuilder::new()
        .with_build_nodes(true)
        .build(&parsed.program);
    let semantic = built.semantic;
    let mut tools = Vec::new();
    for start in uses(&semantic, "tools") {
        let path = called(&semantic, start).map_err(|(at, reason)| {
            let (line, column) = place(code, at);
            Failure {
                kind: "UnsupportedSyntax",
                message: format!("{reason} (line {line}, column {column})"),
                at,
            }
        })?;
        if !tools.contains(&path) {
            tools.push(path);
        }
    }
    Ok(Found {
        tools,
        fetch: !uses(&semantic, "fetch").is_empty(),
    })
}

#[test]
fn finds_the_tools_a_program_names() {
    let own = |code: &str| match scan(code) {
        Ok(found) => (found.tools.join(" "), found.fetch),
        Err(own) => (own.message, false),
    };
    let code = "const a = await tools.b.c({}); (tools?.['b']!)['d-e'](1); tools.b.c(); tools.shell({command: tools.name()})";
    assert_eq!(own(code), ("b.c b.d-e shell name".into(), false));
    // A name of the program's own is not the global one.
    let code = "const f = (tools: any, fetch) => tools[fetch]; { const tools = {}; tools.x() } x.tools; ({tools: 1}); type T = typeof tools";
    assert_eq!(own(code), (String::new(), false));
    assert_eq!(own("return [() => fetch('x')]"), (String::new(), true));
    for (code, reason) in [
        ("tools[name]()", "statically"),
        ("tools.a[`b`]()", "statically"),
        ("const { a } = tools; a()", "directly"),
        ("f(tools)", "directly"),
        ("f(tools.a.b)", "directly"),
        ("tools()", "directly"),
        ("({ tools })", "directly"),
    ] {
        assert!(own(code).0.contains(reason), "{code}: {}", own(code).0);
    }
    assert!(own("1;\n tools.a").0.ends_with("(line 2, column 2)"));
}
