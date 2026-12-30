//! The structure of Python, JavaScript and TypeScript code: which brackets and
//! JSX tags belong together, how deep they are, where blocks start and end, and
//! which names are variables. The editor colours code by it.
//!
//! GTK-free: `ui::code_colours` calls [`read`] on a worker thread. Offsets count
//! characters and lines count as in a GtkTextBuffer. The same on Linux and macOS.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use tree_sitter::{Language, Node, Parser};

/// A file with a longer line (in characters) is minified code: not read.
pub const MAX_LINE: usize = 5_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Grammar {
    Python,
    /// Also reads JSX.
    JavaScript,
    TypeScript,
    Tsx,
}

impl Grammar {
    fn language(self) -> Language {
        match self {
            Grammar::Python => tree_sitter_python::LANGUAGE.into(),
            Grammar::JavaScript => tree_sitter_javascript::LANGUAGE.into(),
            Grammar::TypeScript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
            Grammar::Tsx => tree_sitter_typescript::LANGUAGE_TSX.into(),
        }
    }
}

/// The grammar for `path`: the files that also have Go to definition.
pub fn grammar_of(path: &Path) -> Option<Grammar> {
    Some(match crate::lsp::lang_of(path)?.1 {
        "python" => Grammar::Python,
        "typescript" => Grammar::TypeScript,
        "typescriptreact" => Grammar::Tsx,
        _ => Grammar::JavaScript,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MarkKind {
    Bracket,
    Tag,
    Keyword,
    Variable,
}

/// Text to colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mark {
    pub start: u32,
    pub end: u32,
    pub kind: MarkKind,
    /// The depth, from 0; for a variable the number of its name.
    pub colour: usize,
}

/// A line down the inside of a block. Lines count from 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Guide {
    /// The line that opens the block; the guide sits at its indent.
    pub head: u32,
    pub first: u32,
    pub last: u32,
    pub depth: usize,
}

/// A bracket pair, a JSX element or a Python block with the line that opens it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Scope {
    pub start: u32,
    pub end: u32,
    pub depth: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Structure {
    /// By start.
    pub marks: Vec<Mark>,
    pub guides: Vec<Guide>,
    pub scopes: Vec<Scope>,
}

/// Numbers given to variable names in the order they were first seen. Kept while
/// a file is open, so that a name keeps its colour as others come and go.
#[derive(Debug, Clone, Default)]
pub struct Names(HashMap<String, usize>);

/// The structure of `text`; empty for minified code.
pub fn read(grammar: Grammar, text: &str, names: &mut Names) -> Structure {
    let Some(places) = Places::of(text) else {
        return Structure::default();
    };
    let mut parser = Parser::new();
    if parser.set_language(&grammar.language()).is_err() {
        return Structure::default();
    }
    let python = grammar == Grammar::Python;
    let Some(reader) = Reader::of(&mut parser, text, python) else {
        return Structure::default();
    };
    let lone = reader.lone();
    if lone.iter().all(Vec::is_empty) {
        return reader.finish(&places, names);
    }
    // While a bracket or tag has no partner yet, the parser can take all the code
    // after it for one long value. Without it, it reads the rest as usual. One of
    // them can also hide the partner of another: leave out as few as possible.
    let mut best: Option<(usize, Structure, Names)> = None;
    for lone in lone {
        if lone.is_empty() || best.as_ref().is_some_and(|(least, ..)| *least == 1) {
            continue;
        }
        let mut source = without(text, &lone);
        let Some(mut reader) = Reader::of(&mut parser, &source, python) else {
            continue;
        };
        let rest = reader.lone().concat();
        let left_out = lone.len() + rest.len();
        if best.as_ref().is_some_and(|(least, ..)| *least <= left_out) {
            continue;
        }
        if !rest.is_empty() {
            source = without(&source, &rest);
            let Some(again) = Reader::of(&mut parser, &source, python) else {
                continue;
            };
            reader = again;
        }
        let mut names = names.clone();
        let structure = reader.finish(&places, &mut names);
        best = Some((left_out, structure, names));
    }
    let Some((_, structure, known)) = best else {
        return Structure::default();
    };
    *names = known;
    structure
}

/// `text` with spaces in place of brackets and tags.
fn without(text: &str, marks: &[Vec<Span>]) -> String {
    let mut out = String::with_capacity(text.len());
    let mut spans: Vec<Span> = marks.iter().flatten().copied().collect();
    spans.sort();
    let mut from = 0;
    for (start, end) in spans {
        if start >= from {
            out.push_str(&text[from..start]);
            out.extend(std::iter::repeat_n(' ', end - start));
            from = end;
        }
    }
    out.push_str(&text[from..]);
    out
}

impl Structure {
    /// The bracket pair, element or block around offset `at`, both ends
    /// included; `level` 1 is the one around that, and so on to the outermost.
    pub fn scope_at(&self, at: u32, level: usize) -> Option<Scope> {
        let mut around: Vec<Scope> = self.scopes.iter().copied().filter(|s| s.start <= at && at <= s.end).collect();
        around.sort_by_key(|s| (s.end - s.start, std::cmp::Reverse(s.start)));
        around.get(level).or(around.last()).copied()
    }

    /// The guide of the innermost block that holds `line`, the line that opens it included.
    pub fn guide_at(&self, line: u32) -> Option<usize> {
        (0..self.guides.len())
            .filter(|&i| self.guides[i].first <= line + 1 && line <= self.guides[i].last)
            .min_by_key(|&i| (self.guides[i].last - self.guides[i].first, std::cmp::Reverse(i)))
    }

    /// `delta` lines were added after `line` (removed, if negative): keep the
    /// guides in place until the text is read again.
    pub fn shift_lines(&mut self, line: u32, delta: i32) {
        let to = |l: u32| if l > line { l.saturating_add_signed(delta).max(line) } else { l };
        for g in &mut self.guides {
            (g.head, g.first, g.last) = (to(g.head), to(g.first), to(g.last));
        }
    }
}

/// Byte positions as character offsets and lines.
struct Places {
    /// The character at each byte; none for ASCII, where they are the same.
    chars: Option<Vec<u32>>,
    /// Byte each line starts at, and the byte of its first text.
    lines: Vec<(usize, usize)>,
}

impl Places {
    fn of(text: &str) -> Option<Places> {
        let mut lines = vec![];
        let (mut start, mut length, mut blank) = (0, 0, None);
        let mut it = text.char_indices().peekable();
        while let Some((i, c)) = it.next() {
            // What GtkTextBuffer takes for the end of a line.
            if matches!(c, '\n' | '\r' | '\u{2029}') {
                let mut next = i + c.len_utf8();
                if c == '\r' && it.next_if(|(_, c)| *c == '\n').is_some() {
                    next += 1;
                }
                lines.push((start, blank.unwrap_or(i)));
                (start, length, blank) = (next, 0, None);
                continue;
            }
            length += 1;
            if length > MAX_LINE {
                return None;
            }
            if blank.is_none() && c != ' ' && c != '\t' {
                blank = Some(i);
            }
        }
        lines.push((start, blank.unwrap_or(text.len())));
        let chars = (!text.is_ascii()).then(|| {
            let mut chars = Vec::with_capacity(text.len() + 1);
            for (n, c) in text.chars().enumerate() {
                chars.resize(chars.len() + c.len_utf8(), n as u32);
            }
            chars.push(text.chars().count() as u32);
            chars
        });
        Some(Places { chars, lines })
    }

    fn char(&self, byte: usize) -> u32 {
        self.chars.as_ref().map_or(byte as u32, |c| c[byte])
    }

    fn line(&self, byte: usize) -> u32 {
        self.lines.partition_point(|(start, _)| *start <= byte) as u32 - 1
    }

    fn first_on_its_line(&self, byte: usize) -> bool {
        self.lines[self.line(byte) as usize].1 == byte
    }
}

type Span = (usize, usize);

/// What a bracket or tag must meet to be closed.
#[derive(Clone, PartialEq, Eq)]
enum Opener<'a> {
    Bracket(char),
    Tag(&'a str),
    /// A tag that closes itself.
    Single,
}

struct Open<'a> {
    what: Opener<'a>,
    marks: Vec<Span>,
}

struct Pair {
    kind: MarkKind,
    span: Span,
    marks: Vec<Span>,
}

/// A Python block with the statement that opens it.
struct Block {
    span: Span,
    head: usize,
    colon: usize,
    depth: usize,
}

#[derive(Default)]
struct Reader<'a> {
    text: &'a str,
    python: bool,
    open: Vec<Open<'a>>,
    pairs: Vec<Pair>,
    blocks: Vec<Block>,
    /// Python blocks around the current node.
    depth: usize,
    keywords: Vec<(Span, usize)>,
    /// Brackets and tags without a partner; `open` holds more at the end.
    lone: Vec<Open<'a>>,
    /// Where the latest tag's name ends: no variables before that.
    tag_end: usize,
    bound: HashSet<&'a str>,
    /// Names used as values: variables, if they are bound somewhere.
    uses: Vec<Span>,
}

impl<'a> Reader<'a> {
    fn of(parser: &mut Parser, text: &'a str, python: bool) -> Option<Self> {
        let tree = parser.parse(text, None)?;
        let mut reader = Reader {
            text,
            python,
            ..Default::default()
        };
        reader.walk(tree.root_node());
        Some(reader)
    }

    /// The marks of everything without a partner: closing tags, opening tags, brackets.
    fn lone(&self) -> [Vec<Vec<Span>>; 3] {
        let mut lone = [vec![], vec![], vec![]];
        for open in self.lone.iter().chain(&self.open) {
            let kind = match open.what {
                Opener::Tag(_) if self.text[open.marks[0].0..].starts_with("</") => 0,
                Opener::Tag(_) => 1,
                Opener::Bracket(_) => 2,
                Opener::Single => continue,
            };
            lone[kind].push(open.marks.clone());
        }
        lone
    }

    /// Every node in the order of the text, without recursion: code can be
    /// nested as deep as it likes.
    fn walk(&mut self, root: Node) {
        let mut cursor = root.walk();
        // The nodes around the current one, and whether names under each are being
        // given a value. (`Node::parent` searches from the root every time.)
        let mut around: Vec<(Node, bool)> = vec![];
        loop {
            let node = cursor.node();
            let bind = self.enter(node, cursor.field_name(), &around);
            if cursor.goto_first_child() {
                around.push((node, bind));
                continue;
            }
            loop {
                if self.python && cursor.node().kind() == "block" {
                    self.depth -= 1;
                }
                if cursor.goto_next_sibling() {
                    break;
                }
                if !cursor.goto_parent() {
                    return;
                }
                around.pop();
            }
        }
    }

    fn enter(&mut self, node: Node, field: Option<&str>, nodes: &[(Node, bool)]) -> bool {
        let Some(&(parent, bind)) = nodes.last() else { return false };
        if node.is_missing() {
            return false;
        }
        let (kind, around) = (node.kind(), parent.kind());
        if !node.is_named() {
            self.token(node, kind, around);
            return false;
        }
        match kind {
            "block" if self.python => {
                self.block(node, parent, nodes.iter().rev().nth(1).map(|(n, _)| *n));
                self.depth += 1;
            }
            "jsx_opening_element" | "jsx_self_closing_element" => self.open_tag(node, kind == "jsx_opening_element"),
            "jsx_closing_element" => {
                self.tag_end = node.end_byte();
                self.close(Opener::Tag(self.tag_name(node)), node.byte_range());
            }
            _ => {}
        }
        let binds = if self.python {
            python_binds(field, around, bind)
        } else {
            script_binds(parent, field, bind)
        };
        if matches!(
            kind,
            "identifier" | "shorthand_property_identifier" | "shorthand_property_identifier_pattern"
        ) {
            self.name(node, field, nodes, binds);
        }
        binds
    }

    fn token(&mut self, node: Node, kind: &'static str, around: &str) {
        let range = node.byte_range();
        let generic = matches!(around, "type_arguments" | "type_parameters");
        match kind {
            "(" | "[" | "{" | "${" => self.open_bracket(kind.as_bytes()[kind.len() - 1] as char, range.end),
            "<" if generic => self.open_bracket('<', range.end),
            ")" => self.close(Opener::Bracket('('), range),
            "]" => self.close(Opener::Bracket('['), range),
            "}" => self.close(Opener::Bracket('{'), range),
            ">" if generic => self.close(Opener::Bracket('<'), range),
            "/>" => self.close(Opener::Single, range),
            ">" if around == "jsx_opening_element" => {
                if let Some(tag) = self.open.iter_mut().rfind(|o| matches!(o.what, Opener::Tag(_))) {
                    tag.marks.push((range.start, range.end));
                }
            }
            _ if self.python && opens_block(kind) && has_block(around) => {
                self.keywords.push(((range.start, range.end), self.depth));
            }
            _ => {}
        }
    }

    fn open_bracket(&mut self, bracket: char, end: usize) {
        self.open.push(Open {
            what: Opener::Bracket(bracket),
            marks: vec![(end - 1, end)],
        });
    }

    fn tag_name(&self, node: Node) -> &'a str {
        node.child_by_field_name("name").map_or("", |n| &self.text[n.byte_range()])
    }

    fn open_tag(&mut self, node: Node, content: bool) {
        let start = node.start_byte();
        let end = node.child_by_field_name("name").map_or(start + 1, |n| n.end_byte());
        self.tag_end = end;
        self.open.push(Open {
            what: if content {
                Opener::Tag(self.tag_name(node))
            } else {
                Opener::Single
            },
            marks: vec![(start, end)],
        });
    }

    /// Close the nearest `what`. Anything left open inside it has no partner
    /// and stays plain, as does a closer without an opener.
    fn close(&mut self, what: Opener<'a>, range: std::ops::Range<usize>) {
        let Some(at) = self.open.iter().rposition(|o| o.what == what) else {
            self.lone.push(Open {
                what,
                marks: vec![(range.start, range.end)],
            });
            return;
        };
        let skipped = self.open.split_off(at + 1);
        self.lone.extend(skipped);
        let Some(mut open) = self.open.pop() else { return };
        open.marks.push((range.start, range.end));
        self.pairs.push(Pair {
            kind: if matches!(what, Opener::Bracket(_)) {
                MarkKind::Bracket
            } else {
                MarkKind::Tag
            },
            span: (open.marks[0].0, range.end),
            marks: open.marks,
        });
    }

    fn block(&mut self, node: Node, head: Node, around: Option<Node>) {
        if !has_block(head.kind()) {
            return;
        }
        let colon = head
            .children(&mut head.walk())
            .take_while(|n| n.id() != node.id())
            .filter(|n| n.kind() == ":")
            .last();
        let start = match around {
            Some(p) if p.kind() == "decorated_definition" => p.start_byte(),
            _ => head.start_byte(),
        };
        self.blocks.push(Block {
            span: (start, node.end_byte()),
            head: head.start_byte(),
            colon: colon.map_or(node.start_byte(), |c| c.start_byte()),
            depth: self.depth,
        });
    }

    fn name(&mut self, node: Node, field: Option<&str>, nodes: &[(Node, bool)], bind: bool) {
        let around = nodes.last().map_or("", |(n, _)| n.kind());
        // The name of something that is not a variable.
        let other = match field {
            Some("name") => {
                matches!(
                    around,
                    "function_definition"
                        | "class_definition"
                        | "keyword_argument"
                        | "aliased_import"
                        | "function_declaration"
                        | "generator_function_declaration"
                        | "function_expression"
                        | "function_signature"
                        | "class_declaration"
                        | "class"
                        | "enum_declaration"
                        | "module"
                        | "internal_module"
                ) || around.starts_with("jsx_")
                    || around.starts_with("import_")
            }
            Some("attribute") | Some("alias") => matches!(around, "attribute" | "aliased_import" | "import_specifier"),
            _ => matches!(around, "import_clause" | "namespace_import" | "jsx_closing_element"),
        };
        // `a` and `b` in `from a.b import c`.
        let imported = self.python && nodes.iter().rev().take(4).any(|(n, _)| n.kind().contains("import"));
        let text = &self.text[node.byte_range()];
        if other || imported || node.start_byte() < self.tag_end || (self.python && matches!(text, "self" | "cls")) {
            return;
        }
        if bind {
            self.bound.insert(text);
        }
        self.uses.push((node.start_byte(), node.end_byte()));
    }

    /// Where `block` ends, with the blank lines below it that are indented deeper
    /// than its head: a new line the next statement will be typed on.
    fn with_blank_lines(&self, places: &Places, block: &Block) -> usize {
        let indent = |(start, text): (usize, usize)| text - start;
        let head = indent(places.lines[places.line(block.head) as usize]);
        let mut end = block.span.1;
        let below = places.line(end.saturating_sub(1)) as usize + 1;
        for line in &places.lines[below..] {
            if !matches!(self.text[line.1..].chars().next(), None | Some('\n' | '\r' | '\u{2029}')) {
                break;
            }
            if indent(*line) > head {
                end = line.1;
            }
        }
        end
    }

    fn finish(mut self, places: &Places, names: &mut Names) -> Structure {
        let mut out = Structure::default();
        let mark = |(start, end): Span, kind, colour| Mark {
            start: places.char(start),
            end: places.char(end),
            kind,
            colour,
        };
        let scope = |(start, end): Span, depth| Scope {
            start: places.char(start),
            end: places.char(end),
            depth,
        };
        // Depth counts the matched pairs around each one.
        self.pairs.sort_by_key(|p| p.span.0);
        let mut around: Vec<usize> = vec![];
        let mut heads: HashMap<u32, Guide> = HashMap::new();
        for pair in &self.pairs {
            while around.last().is_some_and(|end| *end <= pair.span.0) {
                around.pop();
            }
            let depth = around.len();
            around.push(pair.span.1);
            out.marks.extend(pair.marks.iter().map(|m| mark(*m, pair.kind, depth)));
            out.scopes.push(scope(pair.span, depth));
            let closer = pair.marks[pair.marks.len() - 1].0;
            let (head, end) = (places.line(pair.span.0), places.line(closer));
            let last = if places.first_on_its_line(closer) {
                end.saturating_sub(1)
            } else {
                end
            };
            if last > head {
                // Pairs come in order: the last one the line opens wins.
                heads.insert(
                    head,
                    Guide {
                        head,
                        first: head + 1,
                        last,
                        depth,
                    },
                );
            }
        }
        out.guides.extend(heads.into_values());
        for block in &self.blocks {
            let end = self.with_blank_lines(places, block);
            out.scopes.push(scope((block.span.0, end), block.depth));
            let first = places.line(block.colon) + 1;
            let last = places.line(end.saturating_sub(1));
            if last >= first {
                out.guides.push(Guide {
                    head: places.line(block.head),
                    first,
                    last,
                    depth: block.depth,
                });
            }
        }
        out.guides.sort_by_key(|g| (g.first, g.head));
        out.marks
            .extend(self.keywords.iter().map(|(k, depth)| mark(*k, MarkKind::Keyword, *depth)));
        for (start, end) in self.uses {
            let name = &self.text[start..end];
            if self.bound.contains(name) {
                let next = names.0.len();
                let number = *names.0.entry(name.to_string()).or_insert(next);
                out.marks.push(mark((start, end), MarkKind::Variable, number));
            }
        }
        out.marks.sort_by_key(|m| m.start);
        out
    }
}

fn opens_block(word: &str) -> bool {
    matches!(
        word,
        "class"
            | "def"
            | "async"
            | "for"
            | "while"
            | "try"
            | "if"
            | "elif"
            | "else"
            | "except"
            | "except*"
            | "finally"
            | "with"
            | "match"
            | "case"
    )
}

/// Python statements and clauses with a block, unlike `for` in a list or `if` in a value.
fn has_block(kind: &str) -> bool {
    matches!(
        kind,
        "class_definition"
            | "function_definition"
            | "for_statement"
            | "while_statement"
            | "try_statement"
            | "if_statement"
            | "elif_clause"
            | "else_clause"
            | "except_clause"
            | "except_group_clause"
            | "finally_clause"
            | "with_statement"
            | "match_statement"
            | "case_clause"
    )
}

/// Whether names under a node that is the `field` of `around` are given a value
/// there. Not in `a.b = c`: the parts of `a.b` are values themselves.
fn python_binds(field: Option<&str>, around: &str, bind: bool) -> bool {
    match (around, field) {
        ("parameters" | "lambda_parameters", _) => true,
        ("default_parameter" | "typed_default_parameter", f) => f == Some("name"),
        ("typed_parameter", f) => f != Some("type"),
        ("assignment" | "augmented_assignment" | "for_statement" | "for_in_clause", f) => f == Some("left"),
        ("named_expression", f) => f == Some("name"),
        ("as_pattern", f) => f == Some("alias"),
        (
            "pattern_list" | "tuple_pattern" | "list_pattern" | "list_splat_pattern" | "dictionary_splat_pattern" | "as_pattern_target"
            // `with a as (b, [c])` and `(b) = a`: reached with `bind` only below a target.
            | "tuple" | "list" | "parenthesized_expression",
            _,
        ) => bind,
        _ => false,
    }
}

fn script_binds(around: Node, field: Option<&str>, bind: bool) -> bool {
    match (around.kind(), field) {
        ("formal_parameters", _) => true,
        ("required_parameter" | "optional_parameter", f) => f == Some("pattern"),
        ("arrow_function", f) => f == Some("parameter"),
        ("catch_clause", f) => f == Some("parameter"),
        ("for_in_statement", f) => f == Some("left"),
        ("assignment_expression", f) => f == Some("left"),
        ("variable_declarator", f) => {
            // `const f = () => …` names a function.
            let value = around.child_by_field_name("value");
            f == Some("name")
                && !value.is_some_and(|v| matches!(v.kind(), "arrow_function" | "function_expression" | "generator_function" | "class"))
        }
        ("object_assignment_pattern" | "assignment_pattern", f) => bind && f == Some("left"),
        ("pair_pattern", f) => bind && f == Some("value"),
        ("object_pattern" | "array_pattern" | "rest_pattern", _) => bind,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::MarkKind::*;
    use super::*;

    type Seen = Vec<(String, MarkKind, usize)>;

    fn structure(g: Grammar, text: &str) -> Structure {
        read(g, text, &mut Names::default())
    }

    fn cut(text: &str, start: u32, end: u32) -> String {
        text.chars().skip(start as usize).take((end - start) as usize).collect()
    }

    fn marks(g: Grammar, text: &str, kinds: &[MarkKind]) -> Seen {
        let s = structure(g, text);
        assert!(
            s.marks.windows(2).all(|w| w[0].end <= w[1].start),
            "sorted, no overlap: {:?}",
            s.marks
        );
        s.marks
            .iter()
            .filter(|m| kinds.contains(&m.kind))
            .map(|m| (cut(text, m.start, m.end), m.kind, m.colour))
            .collect()
    }

    /// "( 0  [ 1": the text and colour of every mark of `kind`.
    fn show(g: Grammar, text: &str, kind: MarkKind) -> String {
        let all: Vec<String> = marks(g, text, &[kind]).iter().map(|(t, _, c)| format!("{t} {c}")).collect();
        all.join("  ")
    }

    fn guides(g: Grammar, text: &str) -> Vec<(u32, u32, u32, usize)> {
        let mut all: Vec<_> = structure(g, text)
            .guides
            .iter()
            .map(|g| (g.head, g.first, g.last, g.depth))
            .collect();
        all.sort();
        all
    }

    const ALL: [Grammar; 4] = [Grammar::Python, Grammar::JavaScript, Grammar::TypeScript, Grammar::Tsx];

    #[test]
    fn grammars_by_file_name() {
        for (name, want) in [
            ("a.py", Some(Grammar::Python)),
            ("a.pyi", Some(Grammar::Python)),
            ("a.js", Some(Grammar::JavaScript)),
            ("a.jsx", Some(Grammar::JavaScript)),
            ("a.mjs", Some(Grammar::JavaScript)),
            ("a.ts", Some(Grammar::TypeScript)),
            ("a.cts", Some(Grammar::TypeScript)),
            ("a.tsx", Some(Grammar::Tsx)),
            ("a.rs", None),
            ("Makefile", None),
        ] {
            assert_eq!(grammar_of(Path::new(name)), want, "{name}");
        }
    }

    #[test]
    fn brackets_by_depth() {
        assert_eq!(
            show(Grammar::Python, "f([1], {2: (3)})", Bracket),
            "( 0  [ 1  ] 1  { 1  ( 2  ) 2  } 1  ) 0"
        );
        for g in [Grammar::JavaScript, Grammar::TypeScript, Grammar::Tsx] {
            assert_eq!(show(g, "f([1], {a: (3)});", Bracket), "( 0  [ 1  ] 1  { 1  ( 2  ) 2  } 1  ) 0");
        }
    }

    #[test]
    fn strings_comments_and_regexes_are_not_code() {
        assert_eq!(show(Grammar::Python, "x = \"(\" # [\ny = '''{'''\n", Bracket), "");
        assert_eq!(show(Grammar::Python, "x = f\"({a[0]}\"", Bracket), "{ 0  [ 1  ] 1  } 0");
        assert_eq!(show(Grammar::JavaScript, "/[(]/; '('; // {\n/* [ */", Bracket), "");
        assert_eq!(show(Grammar::JavaScript, "`(${a[0]}`;", Bracket), "{ 0  [ 1  ] 1  } 0");
        assert_eq!(show(Grammar::JavaScript, "a = <b>(</b>;", Bracket), "");
    }

    #[test]
    fn generics_but_not_less_than() {
        assert_eq!(
            show(Grammar::TypeScript, "let m: Map<string, Array<T>>;", Bracket),
            "< 0  < 1  > 1  > 0"
        );
        assert_eq!(show(Grammar::Tsx, "function f<T>() {}", Bracket), "< 0  > 0  ( 0  ) 0  { 0  } 0");
        assert_eq!(show(Grammar::TypeScript, "x = a < b && c > d;", Bracket), "");
        assert_eq!(show(Grammar::JavaScript, "x = a < b && c > d;", Bracket), "");
    }

    #[test]
    fn an_unclosed_bracket_changes_nothing_after_it() {
        let py = "def g(a):\n    if a:\n        return [(a)]\n    else:\n        pass\n";
        let js = "function g(a) {\n  if (a) { return [(a)]; }\n}\n";
        let tsx = "const A = () => {\n  return <ul><li>{[1]}</li></ul>;\n};\n";
        for (g, rest) in [
            (Grammar::Python, py),
            (Grammar::JavaScript, js),
            (Grammar::TypeScript, js),
            (Grammar::Tsx, tsx),
        ] {
            let kinds = [Bracket, Tag, Keyword];
            let want = marks(g, rest, &kinds);
            assert!(!want.is_empty());
            for broken in ["x = (1\n", "x = [1\n", "x = {1\n", "x = 1)\n", "x = 1]\n", "f(a, [\n"] {
                let text = format!("{broken}{rest}");
                assert_eq!(marks(g, &text, &kinds), want, "{g:?} after {broken:?}");
            }
        }
        // Inside a pair too: the pair around it keeps its colours.
        assert_eq!(show(Grammar::JavaScript, "f({ a: [1, 2 });", Bracket), "( 0  { 1  } 1  ) 0");
    }

    #[test]
    fn jsx_tags_match() {
        for g in [Grammar::JavaScript, Grammar::Tsx] {
            assert_eq!(
                show(g, "a = <ul id=\"x\"><li>b<br/></li></ul>;", Tag),
                "<ul 0  > 0  <li 1  > 1  <br 2  /> 2  </li> 1  </ul> 0"
            );
            assert_eq!(show(g, "a = <><a.b /></>;", Tag), "< 0  > 0  <a.b 1  /> 1  </> 0");
            let text = "a = (<p>{b.map((c) => (<i k={c}/>))}</p>);";
            assert_eq!(show(g, text, Tag), "<p 1  > 1  <i 5  /> 5  </p> 1");
            assert_eq!(show(g, text, Bracket), "( 0  { 2  ( 3  ( 4  ) 4  ( 4  { 6  } 6  ) 4  ) 3  } 2  ) 0");
            // A tag left open stays plain; the ones around it keep their colours.
            assert_eq!(show(g, "a = <ul><li>b</ul>;", Tag), "<ul 0  > 0  </ul> 0");
        }
    }

    #[test]
    fn a_tag_being_typed_changes_nothing_around_it() {
        let text = |new: &str| format!("const A = () => {{\n  return (\n    <ul>\n{new}      <b>{{x}}</b>\n    </ul>\n  );\n}};\n");
        for g in [Grammar::JavaScript, Grammar::Tsx] {
            let want = marks(g, &text(""), &[Bracket, Tag]);
            assert!(want.contains(&("<b".into(), Tag, 3)), "{want:?}");
            for new in ["      <li>\n", "      <li key=\"a\">\n", "      </li>\n"] {
                assert_eq!(marks(g, &text(new), &[Bracket, Tag]), want, "{g:?} {new:?}");
            }
            // A bracket missing in an element leaves the element's colours alone.
            assert_eq!(show(g, "a = <p>{b.map((c) => (<i/>)}</p>;", Tag), "<p 0  > 0  <i 3  /> 3  </p> 0");
        }
    }

    #[test]
    fn a_new_line_belongs_to_the_python_block_above() {
        let text = "class A:\n    def f():\n        a = 1\n        ";
        let s = structure(Grammar::Python, text);
        let end = text.len() as u32;
        assert_eq!(s.guide_at(3).map(|i| s.guides[i].head), Some(1));
        assert_eq!(s.scope_at(end, 0).map(|x| cut(text, x.start, x.end)), Some(text[13..].into()));
        // Not one at the level of `def`, nor empty lines before other code.
        let s = structure(Grammar::Python, "class A:\n    def f():\n        a = 1\n    ");
        assert_eq!(s.guide_at(3).map(|i| s.guides[i].head), Some(0));
        assert_eq!(guides(Grammar::Python, "def f():\n    a\n\n\nb\n"), [(0, 1, 1, 0)]);
    }

    #[test]
    fn python_keywords_follow_their_block() {
        let k = |t: &str| show(Grammar::Python, t, Keyword);
        assert_eq!(
            k("if a:\n    if b:\n        pass\n    elif c:\n        pass\n    else:\n        pass\nelse:\n    pass\n"),
            "if 0  if 1  elif 1  else 1  else 0"
        );
        assert_eq!(
            k("def f():\n    try:\n        x\n    except E:\n        y\n    else:\n        z\n    finally:\n        w\n"),
            "def 0  try 1  except 1  else 1  finally 1"
        );
        assert_eq!(k("match a:\n    case 1:\n        pass\n"), "match 0  case 1");
        assert_eq!(
            k("class A:\n    async def f(self):\n        while x:\n            with y:\n                for z in w:\n                    pass\n"),
            "class 0  async 1  def 1  while 2  with 3  for 4"
        );
        assert_eq!(k("a = [b for b in c if b]\nd = e if f else g\nreturn a\n"), "");
        assert_eq!(show(Grammar::JavaScript, "if (a) { for (;;) {} }", Keyword), "");
    }

    #[test]
    fn variables() {
        let v = |g, t: &str| show(g, t, Variable);
        let py = Grammar::Python;
        assert_eq!(
            v(py, "def f(self, a, b=c, *d, e: int = 1, **g):\n    self.a = a.b\n"),
            "a 0  b 1  d 2  e 3  g 4  a 0"
        );
        assert_eq!(v(py, "x, (y, *z) = w\nx.y = z[x]\n"), "x 0  y 1  z 2  x 0  z 2  x 0");
        assert_eq!(
            v(py, "for i in j:\n    pass\nk = [m for m in n]\nlambda o: o\n"),
            "i 0  k 1  m 2  m 2  o 3  o 3"
        );
        assert_eq!(
            v(
                py,
                "with a() as b:\n    pass\ntry:\n    pass\nexcept E as c:\n    c\nif (d := 1): d\n"
            ),
            "b 0  c 1  c 1  d 2  d 2"
        );
        // Not functions, classes, imports, attributes or argument names.
        assert_eq!(v(py, "import a\nfrom b import c\ndef d(): pass\nclass E: pass\na.x(y=c)\n"), "");
        assert_eq!(v(py, "k = 1\nf(k=k)\nm.k\n"), "k 0  k 0");
        assert_eq!(
            v(
                py,
                "from os import a\nfrom x.b import c as d\nimport e.f, g\ndef f(a, b, c, d, e, g): e\n"
            ),
            "a 0  b 1  c 2  d 3  e 4  g 5  e 4"
        );
        assert_eq!(v(py, "with a() as (b, [c]):\n    b[c]\n"), "b 0  c 1  b 0  c 1");
        for g in [Grammar::JavaScript, Grammar::TypeScript, Grammar::Tsx] {
            assert_eq!(
                v(g, "function f(a, { b, c: d, e = 1 }, [g], ...h) { return a.b + d; }"),
                "a 0  b 1  d 2  e 3  g 4  h 5  a 0  d 2"
            );
            assert_eq!(
                v(g, "const a = 1; let { b } = a; const o = { a, b: 2 };"),
                "a 0  b 1  a 0  o 2  a 0"
            );
            assert_eq!(
                v(g, "for (const i of j) { i; } try {} catch (e) { e; } p = (q) => q; r => r;"),
                "i 0  i 0  e 1  e 1  p 2  q 3  q 3  r 4  r 4"
            );
            // Names of functions and classes.
            assert_eq!(
                v(g, "const F = () => 1; function G() {} class H {} F(); G(); import I from 'x'; I();"),
                ""
            );
        }
        assert_eq!(v(Grammar::TypeScript, "function f(a: B, c?: D) { return a; }"), "a 0  c 1  a 0");
    }

    #[test]
    fn a_name_keeps_its_number() {
        let mut names = Names::default();
        let g = Grammar::Python;
        read(g, "b = 1\nc = 2\n", &mut names);
        let text = "a = 0\nb = 1\nc = 2\n";
        let colours: Vec<_> = read(g, text, &mut names)
            .marks
            .iter()
            .map(|m| (cut(text, m.start, m.end), m.colour))
            .collect();
        assert_eq!(colours, [("a".into(), 2), ("b".into(), 0), ("c".into(), 1)]);
    }

    #[test]
    fn guides_run_down_each_block() {
        let py = Grammar::Python;
        // A comment first, a blank line within.
        assert_eq!(guides(py, "def f():\n    # c\n    a\n\n    b\nc\n"), [(0, 1, 4, 0)]);
        assert_eq!(guides(py, "if x: y\nz\n"), []);
        assert_eq!(
            guides(py, "class A:\n    def f(\n        a,\n    ):\n        b\n"),
            [(0, 1, 4, 0), (1, 2, 2, 0), (1, 4, 4, 1)]
        );
        assert_eq!(
            guides(py, "if a:\n    b\nelif c:\n    d\nelse:\n    e\n"),
            [(0, 1, 1, 0), (2, 3, 3, 0), (4, 5, 5, 0)]
        );
        assert_eq!(guides(py, "x = f(1,\n      2)\n"), [(0, 1, 1, 0)]);
        for g in [Grammar::JavaScript, Grammar::TypeScript, Grammar::Tsx] {
            assert_eq!(guides(g, "foo(({\n  a,\n}));\n"), [(0, 1, 1, 2)], "the last one opened");
            assert_eq!(guides(g, "if (a) {\n  b;\n} else {\n  c;\n}\n"), [(0, 1, 1, 0), (2, 3, 3, 0)]);
            assert_eq!(guides(g, "f(\r\n  1,\r\n);\r\n"), [(0, 1, 1, 0)]);
            assert_eq!(guides(g, "f(\n);\n"), []);
        }
        assert_eq!(
            guides(Grammar::Tsx, "a = (\n  <p>\n    b\n  </p>\n);\n"),
            [(0, 1, 3, 0), (1, 2, 2, 1)]
        );
    }

    #[test]
    fn the_guide_and_scope_at_the_cursor() {
        let text = "class A:\n    @dec\n    def f(self):\n        if a:\n            g([1, 2])\n";
        let s = structure(Grammar::Python, text);
        let depth_at = |line| s.guide_at(line).map(|i| s.guides[i].head);
        assert_eq!(
            [0, 1, 2, 3, 4, 5].map(depth_at),
            [Some(0), Some(0), Some(2), Some(3), Some(3), None]
        );
        let at = text.find("1,").unwrap() as u32;
        let grown: Vec<String> = (0..7)
            .map(|l| s.scope_at(at, l).unwrap())
            .map(|x| cut(text, x.start, x.end))
            .collect();
        assert_eq!(grown[0], "[1, 2]");
        assert_eq!(grown[1], "([1, 2])");
        assert_eq!(grown[2], "if a:\n            g([1, 2])");
        assert!(grown[3].starts_with("@dec\n    def f") && grown[3].ends_with("g([1, 2])"));
        assert_eq!(grown[4], text.trim_end());
        assert_eq!((&grown[5], &grown[6]), (&grown[4], &grown[4]), "stops at the outermost");
        // Just after the closing bracket still counts; outside everything nothing does.
        assert_eq!(s.scope_at(at + 5, 0).map(|x| cut(text, x.start, x.end)), Some("[1, 2]".into()));
        assert_eq!(structure(Grammar::Python, "a = 1\n").scope_at(2, 0), None);
    }

    #[test]
    fn guides_move_with_edited_lines() {
        let mut s = structure(Grammar::JavaScript, "a(\n  1,\n);\nb(\n  2,\n  3,\n);\n");
        let lines = |s: &Structure| s.guides.iter().map(|g| (g.head, g.first, g.last)).collect::<Vec<_>>();
        assert_eq!(lines(&s), [(0, 1, 1), (3, 4, 5)]);
        s.shift_lines(4, 2);
        assert_eq!(lines(&s), [(0, 1, 1), (3, 4, 7)]);
        s.shift_lines(1, -2);
        assert_eq!(lines(&s), [(0, 1, 1), (1, 2, 5)]);
    }

    #[test]
    fn half_typed_code_is_read_too() {
        let py = "@d\nclass A(B):\n    def é(self, *a, b: int = 1):\n        with x() as y, z:\n            return f\"{a[0]!r:>{b}}\" if a else [c for c in {1: (2)}]\n";
        let ts = "export const A = <T,>({ a, b: [c] }: P<Q<T>>) => (\n  <Foo.Bar x={{ a }} {...b}>é {c.map((d) => <li key={d}>`${d}`</li>)}</Foo.Bar>\n);\n";
        for g in ALL {
            for text in [py, ts] {
                for (at, _) in text.char_indices() {
                    for part in [&text[..at], &text[at..]] {
                        let s = structure(g, part);
                        let end = part.chars().count() as u32;
                        assert!(s.marks.iter().all(|m| m.start < m.end && m.end <= end), "{g:?} {part:?}");
                        assert!(s.marks.windows(2).all(|w| w[0].end <= w[1].start), "{g:?} {part:?}");
                        assert!(s.scopes.iter().all(|m| m.start < m.end && m.end <= end), "{g:?} {part:?}");
                        assert!(s.guides.iter().all(|x| x.head < x.first && x.first <= x.last), "{g:?} {part:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn extremes() {
        for g in ALL {
            assert_eq!(structure(g, ""), Structure::default());
            let deep = "[\n".repeat(20_000) + &"]".repeat(4_000);
            assert_eq!(structure(g, &deep).scopes.len(), 4_000, "{g:?}");
            let line = |n: usize| format!("a = [{}]\n", "1".repeat(n - 6));
            assert_eq!(structure(g, &line(MAX_LINE)).scopes.len(), 1);
            assert_eq!(structure(g, &line(MAX_LINE + 1)), Structure::default());
            // Offsets are characters, lines as GTK counts them.
            let s = structure(g, "\"é😀\", f(\u{2029}1\r2\n)");
            assert_eq!((s.scopes[0].start, s.scopes[0].end), (7, 14), "{g:?}");
            assert_eq!((s.guides[0].first, s.guides[0].last), (1, 2), "{g:?}");
        }
    }
}
