use crate::ast::domains::Int;
use crate::ast::domains::range::Range;
use funcmap::{FuncMap, TryFuncMap};
use itertools::Itertools;
use polyquine::Quine;
use serde::{Deserialize, Serialize};
use std::fmt::{Display, Formatter};

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, FuncMap, TryFuncMap, Quine)]
#[path_prefix(conjure_cp::ast)]
pub struct SetAttr<A = Int> {
    pub size: Range<A>,
    /// Optional user-facing representation preference (short name), e.g. `"packed"`.
    ///
    /// Written in Essence as `set (representation packed) of …`. When present, representation selection
    /// heuristics default to this representation if it is applicable.
    pub representation: Option<String>,
}

impl<A> SetAttr<A> {
    pub fn new(size: Range<A>) -> Self {
        Self {
            size,
            representation: None,
        }
    }

    pub fn new_min_max_size(min: A, max: A) -> Self {
        Self::new(Range::Bounded(min, max))
    }

    pub fn new_min_size(min: A) -> Self {
        Self::new(Range::UnboundedR(min))
    }

    pub fn new_max_size(max: A) -> Self {
        Self::new(Range::UnboundedL(max))
    }

    pub fn new_size(sz: A) -> Self {
        Self::new(Range::Single(sz))
    }

    /// Set the representation preference (Essence short name), returning the updated attributes.
    pub fn with_representation(mut self, name: impl Into<String>) -> Self {
        self.representation = Some(name.into());
        self
    }
}

impl<A> Default for SetAttr<A> {
    fn default() -> Self {
        SetAttr {
            size: Range::Unbounded,
            representation: None,
        }
    }
}

impl<A: Display> Display for SetAttr<A> {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        let mut attrs = Vec::new();
        if let Some(representation) = &self.representation {
            attrs.push(format!("representation {representation}"));
        }
        let size = fmt_size("size", &self.size);
        if !size.is_empty() {
            attrs.push(size);
        }
        if attrs.is_empty() {
            Ok(())
        } else {
            write!(f, "({})", attrs.join(", "))
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, FuncMap, TryFuncMap, Quine)]
#[path_prefix(conjure_cp::ast)]
pub struct MSetAttr<A = Int> {
    pub size: Range<A>,
    pub occurrence: Range<A>,
    /// Optional user-facing representation preference (short name), e.g. `"repetition"`.
    ///
    /// Written in Essence as `mset (representation repetition) of …`. When present, representation selection
    /// heuristics default to this representation if it is applicable.
    #[serde(default)]
    pub representation: Option<String>,
}

impl<A> MSetAttr<A> {
    pub fn new(size: Range<A>, occurrence: Range<A>) -> Self {
        Self {
            size,
            occurrence,
            representation: None,
        }
    }

    pub fn new_min_max_size(min: A, max: A) -> Self {
        Self::new(Range::Bounded(min, max), Range::Unbounded)
    }

    pub fn new_min_size(min: A) -> Self {
        Self::new(Range::UnboundedR(min), Range::Unbounded)
    }

    pub fn new_max_size(max: A) -> Self {
        Self::new(Range::UnboundedL(max), Range::Unbounded)
    }

    pub fn new_size(sz: A) -> Self {
        Self::new(Range::Single(sz), Range::Unbounded)
    }

    /// Set the representation preference (Essence short name), returning the updated attributes.
    pub fn with_representation(mut self, name: impl Into<String>) -> Self {
        self.representation = Some(name.into());
        self
    }
}

impl<A: Display> Display for MSetAttr<A> {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        let size_str = fmt_size("size", &self.size);

        // It only makes sense in terms of min and max occurrence for the essence language,
        // so for single ranges it is still presented as min and max occurrence.
        let occ_str = match &self.occurrence {
            Range::Single(x) => format!("minOccur({x}), maxOccur({x})"),
            Range::Bounded(l, r) => format!("minOccur({l}), maxOccur({r})"),
            Range::UnboundedL(r) => format!("maxOccur({r})"),
            Range::UnboundedR(l) => format!("minOccur({l})"),
            Range::Unbounded => "".to_string(),
        };

        let representation_str = self
            .representation
            .as_ref()
            .map(|name| format!("representation {name}"))
            .unwrap_or_default();
        let mut strs = [representation_str, size_str, occ_str]
            .iter()
            .filter(|s| !s.is_empty())
            .join(", ");
        if !strs.is_empty() {
            strs = format!("({})", strs);
        }
        write!(f, "{strs}")
    }
}

impl<A> Default for MSetAttr<A> {
    fn default() -> Self {
        MSetAttr {
            size: Range::Unbounded,
            occurrence: Range::Unbounded,
            representation: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, FuncMap, TryFuncMap, Quine)]
#[path_prefix(conjure_cp::ast)]
pub struct FuncAttr<A = Int> {
    pub size: Range<A>,
    pub partiality: PartialityAttr,
    pub jectivity: JectivityAttr,
    /// Optional user-facing representation preference (short name), e.g. `"packed"`.
    ///
    /// Written in Essence as `function (representation packed, …)`. When present, representation
    /// selection heuristics default to this representation if it is applicable.
    pub representation: Option<String>,
}

impl<A> FuncAttr<A> {
    /// Set the representation preference (Essence short name), returning the updated attributes.
    pub fn with_representation(mut self, name: impl Into<String>) -> Self {
        self.representation = Some(name.into());
        self
    }
}

impl<A> Default for FuncAttr<A> {
    fn default() -> Self {
        FuncAttr {
            size: Range::Unbounded,
            // Matches Conjure's own default (`Domain.hs`): a bare `function` with no explicit
            // `total` attribute is partial.
            partiality: PartialityAttr::Partial,
            jectivity: JectivityAttr::None,
            representation: None,
        }
    }
}

impl<A: Display> Display for FuncAttr<A> {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        let size_str = fmt_size("size", &self.size);
        let mut strs = [
            fmt_representation(&self.representation),
            size_str,
            self.partiality.to_string(),
            self.jectivity.to_string(),
        ]
        .iter()
        .filter(|s| !s.is_empty())
        .join(", ");
        if !strs.is_empty() {
            strs = format!("({})", strs);
        }
        write!(f, "{strs}")
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, FuncMap, TryFuncMap, Quine)]
#[path_prefix(conjure_cp::ast)]
pub struct SequenceAttr<A = Int> {
    pub size: Range<A>,
    pub jectivity: JectivityAttr,
    /// Optional user-facing representation preference (short name), e.g. `"packed"`.
    ///
    /// Written in Essence as `sequence{packed} of …`. When present, representation selection
    /// heuristics default to this representation if it is applicable.
    pub representation: Option<String>,
}

impl<A> SequenceAttr<A> {
    /// Set the representation preference (Essence short name), returning the updated attributes.
    pub fn with_representation(mut self, name: impl Into<String>) -> Self {
        self.representation = Some(name.into());
        self
    }
}

impl<A: Clone + From<i32>> SequenceAttr<A> {
    /// An empty alphabet has no positions. An injective sequence can use each value once.
    pub fn position_range(&self, alphabet_size: Option<u64>) -> Range<A> {
        let max = match alphabet_size {
            Some(0) => Some(0.into()),
            n => self.size.high().cloned().or_else(|| {
                if matches!(
                    self.jectivity,
                    JectivityAttr::Injective | JectivityAttr::Bijective
                ) {
                    Some(i32::try_from(n?).ok()?.into())
                } else {
                    None
                }
            }),
        };
        match max {
            Some(last) => Range::Bounded(1.into(), last),
            None => Range::UnboundedR(1.into()),
        }
    }
}

impl<A> Default for SequenceAttr<A> {
    fn default() -> Self {
        SequenceAttr {
            size: Range::Unbounded,
            jectivity: JectivityAttr::None,
            representation: None,
        }
    }
}

impl<A: Display> Display for SequenceAttr<A> {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        let size_str = fmt_size("size", &self.size);
        let mut strs = [
            fmt_representation(&self.representation),
            size_str,
            self.jectivity.to_string(),
        ]
        .iter()
        .filter(|s| !s.is_empty())
        .join(", ");
        if !strs.is_empty() {
            strs = format!("({})", strs);
        }
        write!(f, "{strs}")
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, FuncMap, TryFuncMap, Quine)]
#[path_prefix(conjure_cp::ast)]
pub struct PartitionAttr<A = Int> {
    pub num_parts: Range<A>, // i.e. how many parts there are in the partition
    pub part_len: Range<A>,  // i.e. the size of each constitutent part
    pub is_regular: bool,
    /// Optional user-facing representation preference (short name), e.g. `"packed"`.
    ///
    /// Written in Essence as `partition (representation packed, …)`. When present, representation
    /// selection heuristics default to this representation if it is applicable.
    pub representation: Option<String>,
}

impl<A> PartitionAttr<A> {
    /// Set the representation preference (Essence short name), returning the updated attributes.
    pub fn with_representation(mut self, name: impl Into<String>) -> Self {
        self.representation = Some(name.into());
        self
    }
}

impl<A: Display> Display for PartitionAttr<A> {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        let num_parts_str = fmt_size("numParts", &self.num_parts);
        let part_len_str = fmt_size("partSize", &self.part_len);

        let regular_str = match &self.is_regular {
            true => "regular".to_string(),
            false => String::new(),
        };

        let mut strs = [
            fmt_representation(&self.representation),
            num_parts_str,
            part_len_str,
            regular_str,
        ]
        .iter()
        .filter(|s| !s.is_empty())
        .join(", ");
        if !strs.is_empty() {
            strs = format!("({})", strs);
        }
        write!(f, "{strs}")
    }
}

impl<A> Default for PartitionAttr<A> {
    fn default() -> Self {
        PartitionAttr {
            num_parts: Range::Unbounded,
            part_len: Range::Unbounded,
            is_regular: false,
            representation: None,
        }
    }
}

/// A permutation is inherently total and bijective by definition, so unlike partition or
/// function, its only attribute is a size constraint on `numMoved`, the number of moved points
/// (i.e. the points not fixed by the permutation) -- confirmed against real Conjure's own
/// `numMoved`/`minNumMoved`/`maxNumMoved` keywords (real Conjure does not accept
/// `size`/`minSize`/`maxSize` here, unlike set/relation/etc).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, FuncMap, TryFuncMap, Quine)]
#[path_prefix(conjure_cp::ast)]
pub struct PermutationAttr<A = Int> {
    pub num_moved: Range<A>,
    /// Optional user-facing representation preference (short name), e.g. `"packed"`.
    ///
    /// Written in Essence as `permutation (representation packed, …)`. When present, representation
    /// selection heuristics default to this representation if it is applicable.
    pub representation: Option<String>,
}

impl<A> PermutationAttr<A> {
    /// Set the representation preference (Essence short name), returning the updated attributes.
    pub fn with_representation(mut self, name: impl Into<String>) -> Self {
        self.representation = Some(name.into());
        self
    }
}

impl<A: Display> Display for PermutationAttr<A> {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        let size_str = fmt_size("numMoved", &self.num_moved);
        match &self.representation {
            None if size_str.is_empty() => Ok(()),
            None => write!(f, "({size_str})"),
            Some(representation) if size_str.is_empty() => {
                write!(f, "(representation {representation})")
            }
            Some(representation) => write!(f, "(representation {representation}, {size_str})"),
        }
    }
}

impl<A> Default for PermutationAttr<A> {
    fn default() -> Self {
        PermutationAttr {
            num_moved: Range::Unbounded,
            representation: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Quine)]
pub enum PartialityAttr {
    Total,
    Partial,
}

impl Display for PartialityAttr {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            PartialityAttr::Total => write!(f, "total"),
            PartialityAttr::Partial => write!(f, ""),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Quine)]
pub enum JectivityAttr {
    None,
    Injective,
    Surjective,
    Bijective,
}

impl Display for JectivityAttr {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            JectivityAttr::None => write!(f, ""),
            JectivityAttr::Injective => write!(f, "injective"),
            JectivityAttr::Surjective => write!(f, "surjective"),
            JectivityAttr::Bijective => write!(f, "bijective"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, FuncMap, TryFuncMap, Quine)]
#[path_prefix(conjure_cp::ast)]
pub struct RelAttr<A = Int> {
    pub size: Range<A>,
    pub binary: Vec<BinaryAttr>,
    /// Optional user-facing representation preference (short name), e.g. `"packed"`.
    ///
    /// Written in Essence as `relation (representation packed, …)`. When present, representation
    /// selection heuristics default to this representation if it is applicable.
    pub representation: Option<String>,
}

impl<A> RelAttr<A> {
    /// Set the representation preference (Essence short name), returning the updated attributes.
    pub fn with_representation(mut self, name: impl Into<String>) -> Self {
        self.representation = Some(name.into());
        self
    }
}

impl<A> Default for RelAttr<A> {
    fn default() -> Self {
        RelAttr {
            size: Range::Unbounded,
            binary: Vec::new(),
            representation: None,
        }
    }
}

impl<A: Display> Display for RelAttr<A> {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        let size_str = fmt_size("size", &self.size);
        let mut strs = [
            fmt_representation(&self.representation),
            size_str,
            self.binary.iter().join(", "),
        ]
        .iter()
        .filter(|s| !s.is_empty())
        .join(", ");
        if !strs.is_empty() {
            strs = format!("({})", strs);
        }
        write!(f, "{strs}")
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Quine)]
pub enum BinaryAttr {
    Reflexive,
    Irreflexive,
    Coreflexive,
    Symmetric,
    AntiSymmetric,
    ASymmetric,
    Transitive,
    Total,
    Connex,
    Euclidean,
    Serial,
    Equivalence,
    PartialOrder,
    LeftTotal,
    RightTotal,
    LinearOrder,
    WeakOrder,
    PreOrder,
    StrictPartialOrder,
}

impl Display for BinaryAttr {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            BinaryAttr::Reflexive => write!(f, "reflexive"),
            BinaryAttr::Irreflexive => write!(f, "irreflexive"),
            BinaryAttr::Coreflexive => write!(f, "coreflexive"),
            BinaryAttr::Symmetric => write!(f, "symmetric"),
            BinaryAttr::AntiSymmetric => write!(f, "antiSymmetric"),
            BinaryAttr::ASymmetric => write!(f, "aSymmetric"),
            BinaryAttr::Transitive => write!(f, "transitive"),
            BinaryAttr::Total => write!(f, "total"),
            BinaryAttr::Connex => write!(f, "connex"),
            BinaryAttr::Euclidean => write!(f, "Euclidean"),
            BinaryAttr::Serial => write!(f, "serial"),
            BinaryAttr::Equivalence => write!(f, "equivalence"),
            BinaryAttr::PartialOrder => write!(f, "partialOrder"),
            BinaryAttr::LeftTotal => write!(f, "leftTotal"),
            BinaryAttr::RightTotal => write!(f, "rightTotal"),
            BinaryAttr::LinearOrder => write!(f, "linearOrder"),
            BinaryAttr::WeakOrder => write!(f, "weakOrder"),
            BinaryAttr::PreOrder => write!(f, "preOrder"),
            BinaryAttr::StrictPartialOrder => write!(f, "strictPartialOrder"),
        }
    }
}

impl BinaryAttr {
    /// Parses the Essence keyword for a binary relation attribute (the inverse of `Display`).
    /// Used both by native domain-attribute parsing (`relation (reflexive, ...) of ...`) and by
    /// attribute-as-constraint lifting (`reflexive(r)`).
    pub fn from_keyword(s: &str) -> Option<Self> {
        Some(match s {
            "reflexive" => BinaryAttr::Reflexive,
            "irreflexive" => BinaryAttr::Irreflexive,
            "coreflexive" => BinaryAttr::Coreflexive,
            "symmetric" => BinaryAttr::Symmetric,
            "antiSymmetric" => BinaryAttr::AntiSymmetric,
            "aSymmetric" => BinaryAttr::ASymmetric,
            "transitive" => BinaryAttr::Transitive,
            "total" => BinaryAttr::Total,
            "connex" => BinaryAttr::Connex,
            "Euclidean" => BinaryAttr::Euclidean,
            "serial" => BinaryAttr::Serial,
            "equivalence" => BinaryAttr::Equivalence,
            "partialOrder" => BinaryAttr::PartialOrder,
            "leftTotal" => BinaryAttr::LeftTotal,
            "rightTotal" => BinaryAttr::RightTotal,
            "linearOrder" => BinaryAttr::LinearOrder,
            "weakOrder" => BinaryAttr::WeakOrder,
            "preOrder" => BinaryAttr::PreOrder,
            "strictPartialOrder" => BinaryAttr::StrictPartialOrder,
            _ => return None,
        })
    }
}

/// Format a representation preference as an Essence attribute, or nothing without one.
fn fmt_representation(representation: &Option<String>) -> String {
    match representation {
        Some(representation) => format!("representation {representation}"),
        None => String::new(),
    }
}

/// Format a range as Essence size attribute
#[inline]
fn fmt_size<A: Display>(suffix: &str, sz: &Range<A>) -> String {
    let cap_suffix = capitalize(suffix);
    match sz {
        Range::Single(x) => format!("{suffix} {x}"),
        Range::Bounded(l, r) => format!("min{cap_suffix} {l}, max{cap_suffix} {r}"),
        Range::UnboundedL(r) => format!("max{cap_suffix} {r}"),
        Range::UnboundedR(l) => format!("min{cap_suffix} {l}"),
        Range::Unbounded => "".to_string(),
    }
}

#[inline]
fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        None => String::new(),
        Some(f) => f.to_uppercase().to_string() + c.as_str(),
    }
}
