#![allow(unused)] // TODO: remove once core public APIs are finalized.
#![deny(unused_mut)]
#![warn(unused_imports)]

//! Core domain contracts, state model primitives, and modification metadata.
//!
//! # Intent
//! Defines shared identifiers, snapshot state containers, tag hierarchies,
//! modification ordering specifications, and input representations independent
//! of VM execution internals.
//!
//! # Exclusions
//! Does not own VM instruction layouts, slot tables, or runtime scheduling.

pub mod helper;
mod mod_metadata;

use dashmap::{DashMap, DashSet};
use serde::de::{IgnoredAny, MapAccess, Visitor};
use serde::ser::SerializeMap;
use serde::{Deserialize, Serialize, Serializer};
use std::fmt;
use std::sync::Arc;

fn serialize_optional_object<T: Serialize, S: Serializer>(
    value: &Option<T>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    match value {
        Some(value) => value.serialize(serializer),
        None => serializer.serialize_map(Some(0))?.end(),
    }
}

struct EmptyObject;

impl<'de> Deserialize<'de> for EmptyObject {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct EmptyObjectVisitor;

        impl<'de> Visitor<'de> for EmptyObjectVisitor {
            type Value = EmptyObject;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("an empty object")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                if map.next_key::<IgnoredAny>()?.is_some() {
                    return Err(serde::de::Error::custom("expected an empty object"));
                }
                Ok(EmptyObject)
            }
        }

        deserializer.deserialize_map(EmptyObjectVisitor)
    }
}

fn deserialize_optional_object<'de, T: Deserialize<'de>, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum OptionalObject<T> {
        Empty(EmptyObject),
        Value(T),
    }

    match OptionalObject::<T>::deserialize(deserializer)? {
        OptionalObject::Empty(_) => Ok(None),
        OptionalObject::Value(value) => Ok(Some(value)),
    }
}

/// Top-level snapshot container for game state, tag hierarchy, and custom type data.
///
/// # Contract
/// - Represents a serializable, self-contained game state snapshot.
/// - `tag_tree` and `custom_type` serialize as `{}` when `None` to preserve
///   wire compatibility with empty JSON object expectations.
///
/// # Exclusions
/// - Does not embed executable game rules or VM runtime state.
#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct State {
    root: StateRoot,
    #[serde(
        serialize_with = "serialize_optional_object",
        deserialize_with = "deserialize_optional_object"
    )]
    tag_tree: Option<TagTree>,
    #[serde(
        serialize_with = "serialize_optional_object",
        deserialize_with = "deserialize_optional_object"
    )]
    custom_type: Option<CustomType<CustomTypeVariant>>,
}

impl State {
    /// Creates an initial `State` populated with a default [`StateRoot`] and no
    /// `tag_tree` or `custom_type` overrides.
    pub fn new() -> Self {
        Self {
            root: StateRoot::new(),
            tag_tree: None,
            custom_type: None,
        }
    }
}

impl Default for State {
    fn default() -> Self {
        Self::new()
    }
}

/// Root element of a [`State`] snapshot binding a game identity, schema version,
/// top-level tags, and payload [`Content`].
///
/// # Assumptions
/// - `game_namespace` and `game_identifier` identify the rule implementation
///   capable of interpreting `content` at `schema_version`.
#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct StateRoot {
    state_tags: DashSet<Tag>,
    content_tags: DashSet<Tag>,
    kind_identifier: Identifier,
    kind_namespace: Namespace,
    game_identifier: Identifier,
    game_namespace: Namespace,
    schema_version: u64,
    content: Content,
}

impl StateRoot {
    /// Creates a blank [`StateRoot`] with empty identifiers, version `0`, and
    /// `CustomType::null()` content.
    pub fn new() -> Self {
        Self {
            state_tags: DashSet::new(),
            content_tags: DashSet::new(),
            kind_identifier: Identifier(Arc::from("")),
            kind_namespace: Namespace(Arc::from("")),
            game_identifier: Identifier(Arc::from("")),
            game_namespace: Namespace(Arc::from("")),
            schema_version: 0,
            content: Content::new(),
        }
    }
}

impl Default for StateRoot {
    fn default() -> Self {
        Self::new()
    }
}

/// Typed value node inside a [`State`] element, carrying separate tag sets for
/// its type descriptor and its runtime value.
///
/// # Contract
/// - `type_tags` and `value_tags` remain independent tag sets for the type
///   and value logical elements respectively.
#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Content {
    type_tags: DashSet<Tag>,
    value_tags: DashSet<Tag>,
    type_identifier: Identifier,
    type_namespace: Namespace,
    value: CustomType<CustomTypeVariant>,
}

impl Content {
    /// Creates a [`Content`] node initialized with empty tags and a built-in
    /// `none` (`null`) value.
    pub fn new() -> Self {
        Self {
            type_tags: DashSet::new(),
            value_tags: DashSet::new(),
            type_identifier: Identifier(Arc::from("")),
            type_namespace: Namespace(Arc::from("")),
            value: CustomType::null(),
        }
    }
}

impl Default for Content {
    fn default() -> Self {
        Self::new()
    }
}

/// Hierarchical metadata tag attached to state elements.
///
/// # Contract
/// - Forms a linked path of `(tag_identifier, tag_namespace)` segments via
///   `sub_tag`.
/// - When `sub_tag` is `None`, it serializes as an empty JSON object `{}`.
///
/// # Exclusions
/// - Tags are metadata and are not treated as logical state data elements.
#[derive(Serialize, Deserialize, Ord, PartialOrd, Eq, PartialEq, Hash, Debug, Clone)]
pub struct Tag {
    tag_identifier: Identifier,
    tag_namespace: Namespace,
    #[serde(
        serialize_with = "serialize_optional_object",
        deserialize_with = "deserialize_optional_object"
    )]
    sub_tag: Option<Arc<Tag>>,
}

impl Tag {
    /// Constructs a [`Tag`] with the given identifier, namespace, and optional child segment.
    pub fn new(
        tag_identifier: Identifier,
        tag_namespace: Namespace,
        sub_tag: Option<Arc<Tag>>,
    ) -> Self {
        Self {
            tag_identifier,
            tag_namespace,
            sub_tag,
        }
    }

    /// Returns the built-in `builtin_v0:none` tag.
    pub fn builtin_v0_none() -> Self {
        Self::new(
            Identifier(Arc::from("builtin_v0")),
            Namespace(Arc::from("none")),
            None,
        )
    }
}

/// Tree of registered tags keyed by `(Identifier, Namespace)`.
///
/// # Contract
/// - Serializes through `TagTreeWire` because JSON object keys cannot
///   represent `(Identifier, Namespace)` tuples.
/// - Supports omitting known `builtin_v0` identifiers on leaf branches and
///   propagating omission upward when all children omit their identifiers.
/// - Rejects unknown `builtin_*` namespaces and duplicate sibling keys during
///   deserialization.
#[derive(Debug, Clone)]
pub struct TagTree {
    tree: DashMap<(Identifier, Namespace), Self>,
}

// The wire representation uses a sequence of nodes instead of tuple-keyed
// maps, which are not representable as JSON object keys.
#[derive(Serialize, Deserialize)]
struct TagTreeWire {
    tree: Vec<TagTreeNodeWire>,
}

#[derive(Serialize, Deserialize)]
struct TagTreeNodeWire {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    identifier: Option<Identifier>,
    namespace: Namespace,
    #[serde(default)]
    children: Vec<TagTreeNodeWire>,
}

impl Serialize for TagTree {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        TagTreeWire {
            tree: self
                .tree
                .iter()
                .map(|entry| tree_node_to_wire(entry.key(), entry.value()))
                .collect(),
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for TagTree {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let wire = TagTreeWire::deserialize(deserializer)?;
        let tree = DashMap::new();

        for node in wire.tree {
            let (key, child) = tree_node_from_wire(node).map_err(serde::de::Error::custom)?;
            if tree.insert(key, child).is_some() {
                return Err(serde::de::Error::custom("duplicate TagTree node"));
            }
        }

        Ok(Self { tree })
    }
}

fn tree_node_to_wire(key: &(Identifier, Namespace), value: &TagTree) -> TagTreeNodeWire {
    let children: Vec<_> = value
        .tree
        .iter()
        .map(|entry| tree_node_to_wire(entry.key(), entry.value()))
        .collect();
    // A child whose identifier was omitted is an omitted built-in branch.
    // If every child branch is omitted, omission can propagate to this node.
    let all_children_are_omitted = children.iter().all(|child| child.identifier.is_none());
    let can_omit_identifier = key.0.0.starts_with("builtin_")
        && all_children_are_omitted
        && is_known_builtin_namespace(&key.0, &key.1);

    TagTreeNodeWire {
        identifier: (!can_omit_identifier).then(|| key.0.clone()),
        namespace: key.1.clone(),
        children,
    }
}

fn tree_node_from_wire(
    node: TagTreeNodeWire,
) -> Result<((Identifier, Namespace), TagTree), String> {
    if node.identifier.is_none() && node.children.iter().any(|child| child.identifier.is_some()) {
        return Err(
            "a built-in Tag identifier may be omitted only when all child identifiers are omitted"
                .to_owned(),
        );
    }

    let identifier = match node.identifier {
        Some(identifier) => {
            validate_builtin_namespace(&identifier, &node.namespace)?;
            identifier
        }
        None => infer_builtin_identifier(&node.namespace)?,
    };

    let children = DashMap::new();
    for child_node in node.children {
        let (key, child) = tree_node_from_wire(child_node)?;
        if children.insert(key, child).is_some() {
            return Err("duplicate TagTree child node".to_owned());
        }
    }

    Ok(((identifier, node.namespace), TagTree { tree: children }))
}

fn validate_builtin_namespace(
    identifier: &Identifier,
    namespace: &Namespace,
) -> Result<(), String> {
    if identifier.0.starts_with("builtin_") && !is_known_builtin_namespace(identifier, namespace) {
        return Err(format!(
            "unknown built-in Tag namespace: {}:{}",
            identifier.0, namespace.0
        ));
    }
    Ok(())
}

fn infer_builtin_identifier(namespace: &Namespace) -> Result<Identifier, String> {
    let identifier = Identifier(Arc::from("builtin_v0"));
    if is_known_builtin_namespace(&identifier, namespace) {
        Ok(identifier)
    } else {
        Err(format!(
            "cannot infer a built-in Tag identifier for namespace `{}`",
            namespace.0
        ))
    }
}

fn is_known_builtin_namespace(identifier: &Identifier, namespace: &Namespace) -> bool {
    identifier.0.as_ref() == "builtin_v0"
        && matches!(
            namespace.0.as_ref(),
            "none" | "bool" | "integer" | "float" | "string" | "list" | "map" | "type"
        )
}

/// Generic wrapper pairing a value payload `T` with independent `kind_tags`,
/// `content_tags`, and a `(kind_identifier, kind_namespace)` descriptor.
#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct CustomType<T> {
    kind_tags: DashSet<Tag>,
    content_tags: DashSet<Tag>,
    kind_identifier: Identifier,
    kind_namespace: Namespace,
    content: T,
}

impl CustomType<CustomTypeVariant> {
    /// Creates a `builtin_v0:none` value node with `BuiltinV0TypeNone` content.
    pub fn null() -> Self {
        Self {
            kind_identifier: Identifier(Arc::from("builtin_v0")),
            kind_namespace: Namespace(Arc::from("none")),
            kind_tags: DashSet::from_iter([Tag::builtin_v0_none()]),
            content_tags: DashSet::new(),
            content: CustomTypeVariant::BuiltinV0TypeNone,
        }
    }
}

/// Built-in value variants representable inside [`Content`] and [`CustomType`].
///
/// # Constraints
/// - Currently models a fixed set of `builtin_v0` primitives, lists, and maps.
#[derive(Serialize, Deserialize, Debug, Clone)]
pub enum CustomTypeVariant {
    /// When the kind is `none`, the header must always contain exactly the
    /// following elements; no other elements are allowed:
    ///
    /// - `kind_tags`: `[Tag { tag_identifier: "builtin_v0", tag_namespace: "none" }]`
    /// - `content_tags`: `[]`
    /// - `kind_identifier`: `"builtin_v0"`
    /// - `kind_namespace`: `"none"`
    /// - `content`: `null`
    BuiltinV0TypeNone,
    BuiltinV0TypeBool(CustomType<bool>),
    BuiltinV0TypeInteger(CustomType<i64>),
    BuiltinV0TypeFloat(CustomType<f64>),
    BuiltinV0TypeString(CustomType<String>),
    BuiltinV0TypeList(CustomType<Vec<Content>>),
    BuiltinV0TypeMap(CustomType<DashMap<(Identifier, Namespace), Content>>),
}

/// Shared string identifier.
///
/// # Constraints
/// - Naming convention: `snake_case`.
#[derive(Clone, Debug, Hash, PartialEq, Eq, Ord, PartialOrd, Default, Serialize, Deserialize)]
pub struct Identifier(pub Arc<str>);

/// Shared namespace identifier.
///
/// # Constraints
/// - Naming convention: `snake_case`.
#[derive(Clone, Debug, Hash, PartialEq, Eq, Ord, PartialOrd, Default, Serialize, Deserialize)]
pub struct Namespace(pub Arc<str>);

/// ModificationSpecifications defines a registry specification.
///
/// A specification provides metadata that determines how it participates
/// in the registry execution pipeline:
///
/// 1. base_priority: Defines phase ordering.
/// 2. use_mix_inside_priority: Defines ordering behavior among
///    specifications sharing the same base_priority.
/// 3. namespace: Defines the registry namespace. Duplicate namespaces
///    cause registry conflicts and loading will fail.
///
/// Execution model:
/// - Specifications are executed in ascending base_priority order.
/// - Execution is a sequential State transformation pipeline.
/// - The State produced by one specification becomes the input State
///   for the next.
/// - Results are NOT independently produced and merged later.
///   Composition IS sequential application.
/// - The final State of one base_priority phase becomes the input State
///   for the next phase.
///
/// Notes:
/// - Ordering among specifications sharing the same base_priority is
///   further defined by use_mix_inside_priority() and inside_priority().
/// - These metadata values are logically constant and must not change
///   across calls.
/// - They are not derived from runtime State and are treated as
///   immutable configuration.
pub trait ModificationSpecifications {
    /// Defines the phase in which this specification executes.
    ///
    /// Execution order by numeric priority:
    /// 1. Lower values run earlier.
    /// 2. base_priority < 0: pre-phase (runs before default)
    /// 3. base_priority = 0: default phase
    /// 4. base_priority > 0: post-phase (runs after default)
    ///
    /// Result production:
    /// - Each specification receives the current State and returns
    ///   a new State.
    /// - A specification may read or write any part of the State.
    /// - Preserving fields it does not intend to change is
    ///   RECOMMENDED for compatibility, but not enforced.
    /// - A specification may overwrite or discard changes made by
    ///   earlier specifications; this is the specification author's
    ///   responsibility.
    fn base_priority(&self) -> i64;

    /// Defines how this specification participates in ordering among
    /// specifications that share the same base_priority.
    ///
    /// Execution strategy:
    ///
    /// 1. use_mix_inside_priority = true
    ///    - Participates in the mixed chain.
    ///    - Mixed-chain specifications execute before non-mixed ones.
    ///    - Ordered by inside_priority().
    ///    - Specifications from different namespaces may be interleaved.
    ///    - If inside_priority values are identical, relative order is
    ///      NOT guaranteed.
    ///
    /// 2. use_mix_inside_priority = false
    ///    - Participates in the non-mixed chain.
    ///    - Executes after the mixed chain.
    ///    - Receives the State produced by the previous specification
    ///      in that chain.
    ///    - Relative order between non-mixed specifications is NOT
    ///      guaranteed.
    ///
    /// Determinism contract:
    /// - Whenever relative order is not guaranteed, the involved
    ///   specifications are REQUIRED to be commutative.
    /// - They must produce the same final State regardless of
    ///   execution order.
    /// - This requirement is not verified by the engine.
    /// - Violating this contract may result in non-deterministic
    ///   behavior when registration or iteration order changes.
    fn use_mix_inside_priority(&self) -> bool;

    /// Naming rule: snake_case.
    ///
    /// If multiple specifications share the same namespace,
    /// loading fails.
    fn namespace(&self) -> Namespace;
}

/// Standard host-facing input representation passed into the runtime transition pipeline.
///
/// # Exclusions
/// - Runtime conversion rules to VM values are handled outside this crate.
enum InputVariation {
    Select(u64),
    Number(InputVariationNumber),
    Text(String),
    Custom(InputVariationCustom),
}

/// Numeric variants supported by [`InputVariation`].
enum InputVariationNumber {
    IntegerNumber(i64),
    RationalNumber(i64, i64),
    Float(f64),
    ComplexNumber(i64, i64),
}

/// Custom structured input carrying `namespace:snake_case` tag labels and a typed payload.
struct InputVariationCustom {
    tag_content: Vec<String>,
    value: InputVariationCustomValue,
}

/// Recursive payload variants for [`InputVariationCustom`].
enum InputVariationCustomValue {
    Boolean(bool),
    Number(InputVariationNumber),
    Text(String),
    Vector(Vec<Self>),
    Map(DashMap<String, Self>),
}

/*
Draft design notes for the external state transition surface:
pub trait StateTransition {
    fn transition(state, input: InputVariation) -> state;
}

Intended public entry points:
- `(State, Input) -> Option<State>`: validates `Input` and returns `Some(next_state)`
  when valid, or `None` when invalid.
- `State -> Vec<InputSpace>`: extracts all valid input spaces from `State`,
  assigning distinct indices to distinct input targets.
- Open question: whether `State` should be exposed as a concrete struct or a trait.
*/
