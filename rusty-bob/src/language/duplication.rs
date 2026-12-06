//! Fingerprints of markup subtrees, so that blocks of markup repeated across
//! a codebase can be found.
//!
//! Each language says what its nodes are ([`MarkupRules`]); this module
//! walks the tree, hashes every element with what it contains, and keeps the
//! subtrees large enough to be worth factoring out. Two hashes are kept:
//! the **structure** (tags, attribute names and nesting, so that copies
//! differing only in texts, attribute values and expressions match) and the
//! **exact** text, whitespace aside.

use tree_sitter::Node;

use crate::analysis::Fingerprint;

/// Subtrees with fewer elements are too small to be worth factoring out.
/// Four is the size of a dialog body with its two buttons, the smallest
/// repeated blocks found worth a component on real code.
pub(super) const MINIMUM_ELEMENTS: usize = 4;
/// Subtrees on fewer lines are too small to be worth factoring out.
pub(super) const MINIMUM_LINES: usize = 3;

/// What a node is to the markup.
pub(super) enum Role<'tree> {
    /// An element: its tag, attribute names (shorthands and spreads as
    /// [`DYNAMIC_ATTRIBUTE`]), the nodes holding its content, and nodes to
    /// search for markup of its own that is not its content (JSX in
    /// attribute values). An element whose content is left empty is a leaf.
    Element {
        tag: String,
        attributes: Vec<String>,
        content: Vec<Node<'tree>>,
        detached: Vec<Node<'tree>>,
    },
    /// Control flow or an interpolation (`{#each}`, `{items.map(…)}`): a
    /// slot in its parent's shape, whose content belongs to the parent. A
    /// block without elements (`{name}`) is like text: it adds nothing.
    Block {
        label: &'static str,
        content: Vec<Node<'tree>>,
    },
    /// Its children are looked at.
    Transparent,
    /// Skipped with its children: text, comments, scripts, styles.
    Ignored,
}

/// The name that stands for attributes written without a static name:
/// `{...props}`, `{name}`.
pub(super) const DYNAMIC_ATTRIBUTE: &str = "{…}";

pub(super) trait MarkupRules {
    fn role<'tree>(&self, node: Node<'tree>, source_code: &[u8]) -> Role<'tree>;
}

/// The fingerprints of the subtrees under `root` of at least
/// [`MINIMUM_ELEMENTS`] elements on [`MINIMUM_LINES`] lines, in document
/// order (a parent before its children).
pub(super) fn fingerprints(
    root: Node,
    source_code: &[u8],
    rules: &dyn MarkupRules,
) -> Vec<Fingerprint> {
    let candidates = candidates(root, source_code, rules);
    let mut kept_index: Vec<Option<usize>> = vec![None; candidates.len()];
    let mut fingerprints = Vec::new();
    for (index, candidate) in candidates.iter().enumerate() {
        let large_enough = candidate.element_count >= MINIMUM_ELEMENTS
            && candidate.end_line - candidate.line + 1 >= MINIMUM_LINES;
        if !large_enough {
            continue;
        }
        // The nearest enclosing subtree that is kept: the parent itself,
        // except for detached markup whose parent may be small.
        let mut parent = candidate.parent;
        while let Some(index) = parent
            && kept_index[index].is_none()
        {
            parent = candidates[index].parent;
        }
        kept_index[index] = Some(fingerprints.len());
        fingerprints.push(Fingerprint {
            structure: candidate.structure,
            exact: candidate.exact,
            line: candidate.line,
            end_line: candidate.end_line,
            element_count: candidate.element_count,
            parent: parent.and_then(|index| kept_index[index]),
        });
    }
    fingerprints
}

/// Every element subtree, whatever its size.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Candidate {
    pub(super) structure: u64,
    pub(super) exact: u64,
    pub(super) line: usize,
    pub(super) end_line: usize,
    pub(super) element_count: usize,
    /// The index of the enclosing element's candidate.
    pub(super) parent: Option<usize>,
}

pub(super) fn candidates(
    root: Node,
    source_code: &[u8],
    rules: &dyn MarkupRules,
) -> Vec<Candidate> {
    let mut walker = Walker {
        source_code,
        rules,
        candidates: Vec::new(),
    };
    walker.shapes_of(root, None, &mut Vec::new());
    walker.candidates
}

/// What a subtree contributes to its parent's shape.
struct Shape {
    structure: u64,
    element_count: usize,
}

struct Walker<'a> {
    source_code: &'a [u8],
    rules: &'a dyn MarkupRules,
    candidates: Vec<Candidate>,
}

impl Walker<'_> {
    /// Adds to `shapes` those of the elements and blocks at or under `node`,
    /// looking through transparent nodes.
    fn shapes_of(&mut self, node: Node, parent: Option<usize>, shapes: &mut Vec<Shape>) {
        match self.rules.role(node, self.source_code) {
            Role::Ignored => {}
            Role::Transparent => {
                let mut cursor = node.walk();
                let children: Vec<Node> = node.named_children(&mut cursor).collect();
                for child in children {
                    self.shapes_of(child, parent, shapes);
                }
            }
            Role::Block { label, content } => {
                let children = self.content_shapes(content, parent);
                if children.is_empty() {
                    return;
                }
                let mut hasher = Hasher::new();
                hasher.write_str("block");
                hasher.write_str(label);
                hasher.write_shapes(&children);
                shapes.push(Shape {
                    structure: hasher.finish(),
                    element_count: children.iter().map(|child| child.element_count).sum(),
                });
            }
            Role::Element {
                tag,
                mut attributes,
                content,
                detached,
            } => {
                let index = self.candidates.len();
                self.candidates.push(Candidate {
                    structure: 0,
                    exact: 0,
                    line: node.start_position().row + 1,
                    end_line: node.end_position().row + 1,
                    element_count: 0,
                    parent,
                });
                let children = self.content_shapes(content, Some(index));
                for node in detached {
                    self.shapes_of(node, Some(index), &mut Vec::new());
                }
                attributes.sort_unstable();
                let mut hasher = Hasher::new();
                hasher.write_str("element");
                hasher.write_str(&tag);
                hasher.write_usize(attributes.len());
                for attribute in &attributes {
                    hasher.write_str(attribute);
                }
                hasher.write_shapes(&children);
                let shape = Shape {
                    structure: hasher.finish(),
                    element_count: 1 + children
                        .iter()
                        .map(|child| child.element_count)
                        .sum::<usize>(),
                };
                let candidate = &mut self.candidates[index];
                candidate.structure = shape.structure;
                candidate.exact = exact_hash(&self.source_code[node.byte_range()]);
                candidate.element_count = shape.element_count;
                shapes.push(shape);
            }
        }
    }

    fn content_shapes(&mut self, content: Vec<Node>, parent: Option<usize>) -> Vec<Shape> {
        let mut shapes = Vec::new();
        for node in content {
            self.shapes_of(node, parent, &mut shapes);
        }
        shapes
    }
}

/// The text without whitespace, so that indentation and line breaks do not matter.
fn exact_hash(text: &[u8]) -> u64 {
    let mut hasher = Hasher::new();
    for byte in text.iter().filter(|byte| !byte.is_ascii_whitespace()) {
        hasher.write_byte(*byte);
    }
    hasher.finish()
}

/// 64-bit FNV-1a. Strings are written with their length first, so that
/// `ab` + `c` and `a` + `bc` hash differently.
struct Hasher(u64);

impl Hasher {
    const OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;

    fn new() -> Self {
        Self(Self::OFFSET_BASIS)
    }

    fn write_byte(&mut self, byte: u8) {
        self.0 = (self.0 ^ u64::from(byte)).wrapping_mul(Self::PRIME);
    }

    fn write_u64(&mut self, value: u64) {
        for byte in value.to_le_bytes() {
            self.write_byte(byte);
        }
    }

    fn write_usize(&mut self, value: usize) {
        self.write_u64(value as u64);
    }

    fn write_str(&mut self, text: &str) {
        self.write_usize(text.len());
        for byte in text.bytes() {
            self.write_byte(byte);
        }
    }

    fn write_shapes(&mut self, shapes: &[Shape]) {
        self.write_usize(shapes.len());
        for shape in shapes {
            self.write_u64(shape.structure);
        }
    }

    fn finish(&self) -> u64 {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::Language;
    use crate::language::analyze_file;

    fn hash(parts: &[&str]) -> u64 {
        let mut hasher = Hasher::new();
        for part in parts {
            hasher.write_str(part);
        }
        hasher.finish()
    }

    #[test]
    fn strings_are_hashed_with_their_length() {
        assert_ne!(hash(&["ab", "c"]), hash(&["a", "bc"]));
        assert_ne!(hash(&["", "a"]), hash(&["a", ""]));
        assert_eq!(hash(&["ab", "c"]), hash(&["ab", "c"]));
    }

    #[test]
    fn whitespace_does_not_change_the_exact_hash() {
        assert_eq!(exact_hash(b"<p>\n  a</p>"), exact_hash(b"<p>a</p>"));
        assert_ne!(exact_hash(b"<p>a</p>"), exact_hash(b"<p>b</p>"));
    }

    /// `(line, end_line, element_count, parent)` of a component's fingerprints.
    fn kept(source_code: &str) -> Vec<(usize, usize, usize, Option<usize>)> {
        analyze_file(Language::Svelte, source_code.as_bytes(), "src/A.svelte")
            .fingerprints
            .into_iter()
            .map(|fingerprint| {
                (
                    fingerprint.line,
                    fingerprint.end_line,
                    fingerprint.element_count,
                    fingerprint.parent,
                )
            })
            .collect()
    }

    #[test]
    fn small_subtrees_are_not_kept() {
        // Four elements on three lines: the smallest kept.
        assert_eq!(
            kept("<div>\n<p></p><p></p>\n<p></p></div>"),
            [(1, 3, 4, None)]
        );
        // Three elements, or four on two lines.
        assert!(kept("<div>\n<p></p>\n<p></p></div>").is_empty());
        assert!(kept("<div><p></p>\n<p></p><p></p></div>").is_empty());
    }

    #[test]
    fn a_kept_subtree_points_to_the_nearest_kept_one_enclosing_it() {
        let source_code = "<main>\n  <section>\n    <div>\n      <p></p><p></p>\n      <p></p>\n    </div>\n  </section>\n</main>";
        assert_eq!(
            kept(source_code),
            [(1, 8, 6, None), (2, 7, 5, Some(0)), (3, 6, 4, Some(1))]
        );
    }

    #[test]
    fn markup_detached_from_a_small_element_has_no_kept_parent() {
        let analysis = analyze_file(
            Language::Tsx,
            b"const route = <Route element={\n  <Page>\n    <A /><B /><C />\n  </Page>\n} />;",
            "src/routes.tsx",
        );
        let kept: Vec<(usize, usize, Option<usize>)> = analysis
            .fingerprints
            .iter()
            .map(|fingerprint| {
                (
                    fingerprint.line,
                    fingerprint.element_count,
                    fingerprint.parent,
                )
            })
            .collect();
        assert_eq!(kept, [(2, 4, None)]);
    }
}
