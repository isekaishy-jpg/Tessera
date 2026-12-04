//! Conversion of records between two layouts of one runtime declaration, matched by name.
//!
//! The plan compares each pair of declaration nodes once and holds one move per kept leaf of the
//! declaration: an array's first shared element is compared, and a repeat runs its moves at every
//! shared element. Building a plan costs one step per declaration node and variant, and applying
//! it one step per kept leaf of a record. Report paths are kept as steps over the declaration and
//! rendered only when asked for, so a plan holds no text beyond the declaration's names.

use super::path::push_name;
use super::runtime::{Atom, Place, RecordNode, Slot};
use super::{DynError, Kind, Record, RecordLayout, RecordMut, RecordRef, SchemaInfo};
use std::fmt::Write;

/// What a conversion does with each part of a record, as paths over the source declaration
/// (added members over the target's). `[]` stands for every element two arrays share, and
/// `[a..b]` for the elements from `a` up to `b` that only one array has.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct ConvertReport {
    /// Leaves copied unchanged.
    pub kept: Vec<String>,
    /// Leaves widened: `f32`, `i32` or `u32` to `f64`, `u32` to `u64`.
    pub widened: Vec<String>,
    /// Members and array elements only the target has; they take its declared default, else
    /// their absent value.
    pub added: Vec<String>,
    /// Members, array elements and enum variants only the source has (a variant as
    /// `path.Variant`); their values are lost.
    pub dropped: Vec<String>,
}

/// A lossless widening of one fixed leaf.
#[derive(Clone, Copy, Debug)]
enum Widen {
    /// `f32` to `f64`.
    F32ToF64,
    /// `i32` to `f64`.
    I32ToF64,
    /// `u32` to `f64`.
    U32ToF64,
    /// `u32` to `u64`.
    U32ToU64,
}

/// One step of a plan: a kept leaf's move from the source record into the target record, at
/// positions of the first element of every array around it, or a repeat of the moves after it.
#[derive(Clone, Debug)]
enum Move {
    /// Fixed bytes copied unchanged.
    Bytes {
        /// Source byte offset.
        from: usize,
        /// Target byte offset.
        to: usize,
        /// Byte count.
        len: usize,
    },
    /// A widened fixed leaf.
    Widen {
        /// Source byte offset.
        from: usize,
        /// Target byte offset.
        to: usize,
        /// The widening.
        how: Widen,
    },
    /// A string slot.
    String {
        /// Source slot.
        from: usize,
        /// Target slot.
        to: usize,
    },
    /// An entity slot.
    Entity {
        /// Source slot.
        from: usize,
        /// Target slot.
        to: usize,
    },
    /// An enum index mapped by variant name; a variant the target lacks keeps the template's.
    Enum {
        /// Source byte offset.
        from: usize,
        /// Target byte offset.
        to: usize,
        /// Target index of each source variant.
        map: Box<[Option<u32>]>,
    },
    /// The next `len` moves, the moves of one element, run once for each of `count` elements
    /// two arrays share.
    Repeat {
        /// Shared elements.
        count: usize,
        /// Source element stride.
        stride_a: Place,
        /// Target element stride.
        stride_b: Place,
        /// Moves of one element.
        len: usize,
    },
}

/// One step of a report path.
#[derive(Clone, Debug)]
enum Part {
    /// The record itself; renders as nothing.
    Root,
    /// A member or variant, by name.
    Name(Box<str>),
    /// Every element two arrays share.
    Shared,
    /// The elements from the first index up to the second that only one array has.
    Range(usize, usize),
}

/// The report's paths: each step with its parent step, step 0 the root, and the steps each list
/// names.
#[derive(Clone, Debug)]
struct Paths {
    /// Each step's parent and part.
    steps: Vec<(usize, Part)>,
    /// Leaves copied unchanged.
    kept: Vec<usize>,
    /// Leaves widened.
    widened: Vec<usize>,
    /// Parts only the target has.
    added: Vec<usize>,
    /// Parts only the source has.
    dropped: Vec<usize>,
}

impl Paths {
    /// The paths of an empty report.
    fn new() -> Self {
        Self {
            steps: vec![(0, Part::Root)],
            kept: Vec::new(),
            widened: Vec::new(),
            added: Vec::new(),
            dropped: Vec::new(),
        }
    }

    /// Add `part` after step `parent` and return its step.
    fn step(&mut self, parent: usize, part: Part) -> usize {
        self.steps.push((parent, part));
        self.steps.len() - 1
    }

    /// The canonical text of the path ending at `step`.
    fn text(&self, mut step: usize) -> String {
        let mut chain = Vec::new();
        while step != 0 {
            chain.push(step);
            step = self.steps[step].0;
        }
        let mut text = String::new();
        for &step in chain.iter().rev() {
            match &self.steps[step].1 {
                Part::Root => {}
                Part::Name(name) => push_name(&mut text, name),
                Part::Shared => text.push_str("[]"),
                Part::Range(a, b) => _ = write!(text, "[{a}..{b}]"),
            }
        }
        text
    }

    /// The texts of the paths ending at `steps`.
    fn texts(&self, steps: &[usize]) -> Vec<String> {
        steps.iter().map(|&step| self.text(step)).collect()
    }
}

/// Converts records of one layout into another layout of the same declaration, member by name:
/// the same leaf kind copies; `f32`, `i32` and `u32` widen to `f64` and `u32` to `u64`; enum
/// variants map by name; struct members and array elements only one side has are added or
/// dropped; any other change of kind is [`DynError::Lossy`], named by its path over the
/// declaration as the report names paths.
#[derive(Clone, Debug)]
pub struct ConvertPlan {
    /// The target record before any kept leaf is moved in: zeroed, with declared defaults.
    template: Record,
    /// Kept leaves and the repeats over shared array elements.
    moves: Vec<Move>,
    /// What the plan keeps, widens, adds and drops.
    paths: Paths,
    /// The layouts are the same declaration, so a record converts to itself.
    identity: bool,
}

impl ConvertPlan {
    /// The plan converting records of `from` into records of `to`. Members `to` adds take their
    /// declared default in `defaults` (in `to`'s node numbering), else their absent value.
    pub fn new(
        from: &RecordLayout,
        to: &RecordLayout,
        defaults: &SchemaInfo,
    ) -> Result<Self, DynError> {
        Self::build(from, to, defaults, false)
    }

    /// [`ConvertPlan::new`] for a caller that migrates values itself: a change of kind that
    /// loses values is listed as dropped instead of refused, and its leaf takes the target's
    /// absent value.
    pub fn migrating(
        from: &RecordLayout,
        to: &RecordLayout,
        defaults: &SchemaInfo,
    ) -> Result<Self, DynError> {
        Self::build(from, to, defaults, true)
    }

    /// Compare the layouts; `lenient` lists lossy changes as dropped.
    fn build(
        from: &RecordLayout,
        to: &RecordLayout,
        defaults: &SchemaInfo,
        lenient: bool,
    ) -> Result<Self, DynError> {
        let mut plan = Self {
            template: to.template(defaults)?,
            moves: Vec::new(),
            paths: Paths::new(),
            identity: from.spec() == to.spec(),
        };
        let mut walk = Walk {
            from,
            to,
            lenient,
            plan: &mut plan,
        };
        walk.node(0, 0, Place::default(), Place::default(), 0)?;
        Ok(plan)
    }

    /// What the plan keeps, widens, adds and drops, each path rendered once.
    pub fn report(&self) -> ConvertReport {
        let paths = &self.paths;
        ConvertReport {
            kept: paths.texts(&paths.kept),
            widened: paths.texts(&paths.widened),
            added: paths.texts(&paths.added),
            dropped: paths.texts(&paths.dropped),
        }
    }

    /// The paths of [`ConvertReport::dropped`], each rendered as it is taken.
    pub fn dropped(&self) -> impl ExactSizeIterator<Item = String> + '_ {
        self.paths.dropped.iter().map(|&step| self.paths.text(step))
    }

    /// Whether converting loses a member, array element or enum variant.
    pub fn drops(&self) -> bool {
        !self.paths.dropped.is_empty()
    }

    /// Whether the two layouts are the same declaration, so converting copies the record.
    pub fn is_identity(&self) -> bool {
        self.identity
    }

    /// Convert `source`, a record checked against the plan's source layout.
    pub fn apply(&self, source: RecordRef<'_>) -> Record {
        if self.identity {
            return source.to_record();
        }
        let mut out = self.template.clone();
        run(
            &self.moves,
            source,
            &mut out.view_mut(),
            Place::default(),
            Place::default(),
        );
        out
    }
}

/// Run `moves` from `source` into `target`, every source position moved by `by_a` and every
/// target position by `by_b`.
fn run(
    moves: &[Move],
    source: RecordRef<'_>,
    target: &mut RecordMut<'_>,
    by_a: Place,
    by_b: Place,
) {
    let bytes = source.bytes();
    let mut k = 0;
    while let Some(step) = moves.get(k) {
        k += 1;
        match *step {
            Move::Bytes { from, to, len } => {
                let (from, to) = (from + by_a.bytes, to + by_b.bytes);
                target.bytes()[to..to + len].copy_from_slice(&bytes[from..from + len]);
            }
            Move::Widen { from, to, how } => {
                let word: [u8; 4] = bytes[from + by_a.bytes..][..4].try_into().unwrap();
                let wide: [u8; 8] = match how {
                    Widen::F32ToF64 => f64::from(f32::from_le_bytes(word)).to_le_bytes(),
                    Widen::I32ToF64 => f64::from(i32::from_le_bytes(word)).to_le_bytes(),
                    Widen::U32ToF64 => f64::from(u32::from_le_bytes(word)).to_le_bytes(),
                    Widen::U32ToU64 => u64::from(u32::from_le_bytes(word)).to_le_bytes(),
                };
                let to = to + by_b.bytes;
                target.bytes()[to..to + 8].copy_from_slice(&wide);
            }
            Move::String { from, to } => {
                target.strings()[to + by_b.strings]
                    .clone_from(&source.strings()[from + by_a.strings]);
            }
            Move::Entity { from, to } => {
                target.entities()[to + by_b.entities] = source.entities()[from + by_a.entities];
            }
            Move::Enum { from, to, ref map } => {
                let word = bytes[from + by_a.bytes..][..4].try_into().unwrap();
                if let Some(Some(index)) = map.get(u32::from_le_bytes(word) as usize) {
                    let to = to + by_b.bytes;
                    target.bytes()[to..to + 4].copy_from_slice(&index.to_le_bytes());
                }
            }
            Move::Repeat {
                count,
                stride_a,
                stride_b,
                len,
            } => {
                let body = &moves[k..k + len];
                for i in 0..count {
                    let (a, b) = (by_a.add(stride_a.times(i)), by_b.add(stride_b.times(i)));
                    run(body, source, target, a, b);
                }
                k += len;
            }
        }
    }
}

/// The comparison of two layouts that builds a plan.
struct Walk<'a> {
    /// Source layout.
    from: &'a RecordLayout,
    /// Target layout.
    to: &'a RecordLayout,
    /// List lossy changes as dropped instead of refusing them.
    lenient: bool,
    /// The plan being built.
    plan: &'a mut ConvertPlan,
}

impl Walk<'_> {
    /// Compare source node `a` at `at_a` with target node `b` at `at_b`, both named by the report
    /// step `path`.
    fn node(
        &mut self,
        a: usize,
        b: usize,
        at_a: Place,
        at_b: Place,
        path: usize,
    ) -> Result<(), DynError> {
        let (from, to) = (self.from, self.to);
        match (from.node(a), to.node(b)) {
            (RecordNode::Struct(places_a), RecordNode::Struct(places_b)) => {
                let (Kind::Struct(fields_a), Kind::Struct(fields_b)) =
                    (&from.schema().nodes[a], &to.schema().nodes[b])
                else {
                    unreachable!("struct nodes have struct kinds");
                };
                // A shared member recurses, so the loop names the plan's paths at each use.
                for (fb, place_b) in fields_b.iter().zip(places_b) {
                    let name = Part::Name(fb.name.as_str().into());
                    let member = self.plan.paths.step(path, name);
                    match from.member(a, &fb.name) {
                        Some(i) => {
                            let (fa, place_a) = (&fields_a[i], places_a[i]);
                            let (at_a, at_b) = (at_a.add(place_a), at_b.add(*place_b));
                            self.node(fa.node, fb.node, at_a, at_b, member)?;
                        }
                        None => self.plan.paths.added.push(member),
                    }
                }
                let paths = &mut self.plan.paths;
                for fa in fields_a {
                    if to.member(b, &fa.name).is_none() {
                        let member = paths.step(path, Part::Name(fa.name.as_str().into()));
                        paths.dropped.push(member);
                    }
                }
            }
            (RecordNode::Array(stride_a), RecordNode::Array(stride_b)) => {
                let (Kind::Array(child_a, len_a), Kind::Array(child_b, len_b)) =
                    (&from.schema().nodes[a], &to.schema().nodes[b])
                else {
                    unreachable!("array nodes have array kinds");
                };
                let (len_a, len_b) = (*len_a, *len_b);
                let shared = len_a.min(len_b);
                if shared != 0 {
                    // The first shared element is compared once; a repeat runs its moves at
                    // every shared element.
                    let element = self.plan.paths.step(path, Part::Shared);
                    let at = self.plan.moves.len();
                    self.plan.moves.push(Move::Repeat {
                        count: shared,
                        stride_a: *stride_a,
                        stride_b: *stride_b,
                        len: 0,
                    });
                    self.node(*child_a, *child_b, at_a, at_b, element)?;
                    let body = self.plan.moves.len() - at - 1;
                    if body == 0 {
                        self.plan.moves.pop();
                    } else if let Move::Repeat { len, .. } = &mut self.plan.moves[at] {
                        *len = body;
                    }
                }
                let paths = &mut self.plan.paths;
                if len_b > shared {
                    let range = paths.step(path, Part::Range(shared, len_b));
                    paths.added.push(range);
                }
                if len_a > shared {
                    let range = paths.step(path, Part::Range(shared, len_a));
                    paths.dropped.push(range);
                }
            }
            (RecordNode::Fixed(Atom::Enum(_)), RecordNode::Fixed(Atom::Enum(_))) => {
                let Kind::Enum(variants) = &from.schema().nodes[a] else {
                    unreachable!("enum nodes have enum kinds");
                };
                let paths = &mut self.plan.paths;
                let map = variants
                    .iter()
                    .map(|v| {
                        let index = to.variant_index(b, &v.name);
                        if index.is_none() {
                            let variant = paths.step(path, Part::Name(v.name.as_str().into()));
                            paths.dropped.push(variant);
                        }
                        index
                    })
                    .collect();
                paths.kept.push(path);
                self.plan.moves.push(Move::Enum {
                    from: at_a.bytes,
                    to: at_b.bytes,
                    map,
                });
            }
            (RecordNode::Fixed(x), RecordNode::Fixed(y)) if x == y => {
                self.plan.paths.kept.push(path);
                self.plan.moves.push(Move::Bytes {
                    from: at_a.bytes,
                    to: at_b.bytes,
                    len: x.layout().0,
                });
            }
            (RecordNode::Fixed(x), RecordNode::Fixed(y)) => {
                let how = match (x, y) {
                    (Atom::F32, Atom::F64) => Widen::F32ToF64,
                    (Atom::I32, Atom::F64) => Widen::I32ToF64,
                    (Atom::U32, Atom::F64) => Widen::U32ToF64,
                    (Atom::U32, Atom::U64) => Widen::U32ToU64,
                    _ => return self.lossy(path, x.name(), y.name()),
                };
                self.plan.paths.widened.push(path);
                self.plan.moves.push(Move::Widen {
                    from: at_a.bytes,
                    to: at_b.bytes,
                    how,
                });
            }
            (RecordNode::Slot(Slot::String), RecordNode::Slot(Slot::String)) => {
                self.plan.paths.kept.push(path);
                self.plan.moves.push(Move::String {
                    from: at_a.strings,
                    to: at_b.strings,
                });
            }
            (RecordNode::Slot(Slot::Entity), RecordNode::Slot(Slot::Entity)) => {
                self.plan.paths.kept.push(path);
                self.plan.moves.push(Move::Entity {
                    from: at_a.entities,
                    to: at_b.entities,
                });
            }
            (x, y) => return self.lossy(path, name(x), name(y)),
        }
        Ok(())
    }

    /// A change of kind at the report step `path` that would lose values: refused, or listed as
    /// dropped by a lenient walk.
    fn lossy(&mut self, path: usize, from: &'static str, to: &'static str) -> Result<(), DynError> {
        let paths = &mut self.plan.paths;
        if !self.lenient {
            return Err(DynError::Lossy {
                path: paths.text(path),
                from,
                to,
            });
        }
        paths.dropped.push(path);
        Ok(())
    }
}

/// The name of a layout node's kind in a [`DynError::Lossy`].
fn name(node: &RecordNode) -> &'static str {
    match node {
        RecordNode::Fixed(atom) => atom.name(),
        RecordNode::Slot(Slot::String) => "string",
        RecordNode::Slot(Slot::Entity) | RecordNode::Target => "entity",
        RecordNode::Struct(_) => "struct",
        RecordNode::Array(_) => "array",
    }
}
