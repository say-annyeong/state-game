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

use std::{any::Any, collections::HashMap, fmt, sync::Arc};

use dashmap::{DashMap, DashSet};
use serde::{
    Deserialize, Serialize, Serializer,
    de::{IgnoredAny, MapAccess, Visitor},
    ser::SerializeMap,
};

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
    /// Root state data, including its identity, tags, and content.
    pub root: StateRoot,
    /// Optional hierarchy of registered tags associated with this snapshot.
    #[serde(
        serialize_with = "serialize_optional_object",
        deserialize_with = "deserialize_optional_object"
    )]
    pub tag_tree: Option<TagTree>,
    /// Optional custom type payload associated with this snapshot.
    #[serde(
        serialize_with = "serialize_optional_object",
        deserialize_with = "deserialize_optional_object"
    )]
    pub custom_type: Option<CustomType<CustomTypeVariant>>,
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
    /// Tags attached to the root state element.
    pub state_tags: DashSet<Tag>,
    /// Tags attached to the root content element.
    pub content_tags: DashSet<Tag>,
    /// Identifier of the root state's kind.
    pub kind_identifier: Identifier,
    /// Namespace of the root state's kind.
    pub kind_namespace: Namespace,
    /// Identifier of the game whose rules interpret this state.
    pub game_identifier: Identifier,
    /// Namespace of the game whose rules interpret this state.
    pub game_namespace: Namespace,
    /// Version of the schema used by the root content.
    pub schema_version: u64,
    /// Typed payload stored by this root.
    pub content: Content,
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
    /// Tags describing the type of `value`.
    pub type_tags: DashSet<Tag>,
    /// Tags attached to the value itself.
    pub value_tags: DashSet<Tag>,
    /// Identifier of the type represented by `value`.
    pub type_identifier: Identifier,
    /// Namespace of the type represented by `value`.
    pub type_namespace: Namespace,
    /// Typed value payload and its own kind metadata.
    pub value: CustomType<CustomTypeVariant>,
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
    /// Identifier for this tag segment.
    pub tag_identifier: Identifier,
    /// Namespace for this tag segment.
    pub tag_namespace: Namespace,
    /// Optional child segment extending this tag path.
    #[serde(
        serialize_with = "serialize_optional_object",
        deserialize_with = "deserialize_optional_object"
    )]
    pub sub_tag: Option<Arc<Tag>>,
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
    /// Child trees keyed by each tag's `(identifier, namespace)` pair.
    pub tree: DashMap<(Identifier, Namespace), Self>,
}

// The wire representation uses a sequence of nodes instead of tuple-keyed
// maps, which are not representable as JSON object keys.
#[derive(Serialize, Deserialize)]
struct TagTreeWire {
    pub tree: Vec<TagTreeNodeWire>,
}

#[derive(Serialize, Deserialize)]
struct TagTreeNodeWire {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identifier: Option<Identifier>,
    pub namespace: Namespace,
    #[serde(default)]
    pub children: Vec<TagTreeNodeWire>,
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
#[derive(Debug, Clone)]
pub struct CustomType<T> {
    /// Tags describing the kind of this typed value.
    pub kind_tags: DashSet<Tag>,
    /// Tags attached to the value content.
    pub content_tags: DashSet<Tag>,
    /// Identifier of the value's kind.
    pub kind_identifier: Identifier,
    /// Namespace of the value's kind.
    pub kind_namespace: Namespace,
    /// The value payload.
    pub content: T,
}

#[derive(Serialize)]
struct CustomTypeRef<'a, T> {
    kind_tags: &'a DashSet<Tag>,
    content_tags: &'a DashSet<Tag>,
    kind_identifier: &'a Identifier,
    kind_namespace: &'a Namespace,
    content: &'a T,
}

#[derive(Deserialize)]
struct CustomTypeOwned<T> {
    kind_tags: DashSet<Tag>,
    content_tags: DashSet<Tag>,
    kind_identifier: Identifier,
    kind_namespace: Namespace,
    content: T,
    #[serde(flatten)]
    extra_fields: HashMap<String, IgnoredAny>,
}

impl<T: Serialize + 'static> Serialize for CustomType<T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        validate_none_header(self).map_err(serde::ser::Error::custom)?;

        CustomTypeRef {
            kind_tags: &self.kind_tags,
            content_tags: &self.content_tags,
            kind_identifier: &self.kind_identifier,
            kind_namespace: &self.kind_namespace,
            content: &self.content,
        }
        .serialize(serializer)
    }
}

impl<'de, T: Deserialize<'de> + 'static> Deserialize<'de> for CustomType<T> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let CustomTypeOwned {
            kind_tags,
            content_tags,
            kind_identifier,
            kind_namespace,
            content,
            extra_fields,
        } = CustomTypeOwned::<T>::deserialize(deserializer)?;
        let custom_type = Self {
            kind_tags,
            content_tags,
            kind_identifier,
            kind_namespace,
            content,
        };
        validate_none_header(&custom_type).map_err(serde::de::Error::custom)?;
        if is_none_variant(&custom_type.content) && !extra_fields.is_empty() {
            return Err(serde::de::Error::custom(
                "BuiltinV0TypeNone header contains unsupported fields",
            ));
        }
        Ok(custom_type)
    }
}

fn is_none_variant<T: 'static>(content: &T) -> bool {
    (content as &dyn Any)
        .downcast_ref::<CustomTypeVariant>()
        .is_some_and(|value| matches!(value, CustomTypeVariant::BuiltinV0TypeNone))
}

fn validate_none_header<T: 'static>(custom_type: &CustomType<T>) -> Result<(), &'static str> {
    if !is_none_variant(&custom_type.content) {
        return Ok(());
    }

    if custom_type.kind_tags.len() != 1 || !custom_type.kind_tags.contains(&Tag::builtin_v0_none())
    {
        return Err("BuiltinV0TypeNone requires exactly the builtin_v0:none kind tag");
    }
    if !custom_type.content_tags.is_empty() {
        return Err("BuiltinV0TypeNone requires empty content_tags");
    }
    if custom_type.kind_identifier.0.as_ref() != "builtin_v0" {
        return Err("BuiltinV0TypeNone requires kind_identifier `builtin_v0`");
    }
    if custom_type.kind_namespace.0.as_ref() != "none" {
        return Err("BuiltinV0TypeNone requires kind_namespace `none`");
    }

    Ok(())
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
/// - `BuiltinV0TypeNone` serializes as `null`; its enclosing
///   [`CustomType<CustomTypeVariant>`] validates the required kind header.
#[derive(Debug, Clone)]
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
    /// Boolean value with its type and content tags.
    BuiltinV0TypeBool(CustomType<bool>),
    /// Signed integer value with its type and content tags.
    BuiltinV0TypeInteger(CustomType<i64>),
    /// Floating-point value with its type and content tags.
    BuiltinV0TypeFloat(CustomType<f64>),
    /// String value with its type and content tags.
    BuiltinV0TypeString(CustomType<String>),
    /// List of nested state content values.
    BuiltinV0TypeList(CustomType<Vec<Content>>),
    /// Map of namespace-qualified identifiers to nested state content.
    BuiltinV0TypeMap(CustomType<DashMap<(Identifier, Namespace), Content>>),
}

#[derive(Serialize)]
enum CustomTypeVariantRef<'a> {
    #[serde(rename = "BuiltinV0TypeBool")]
    Bool(&'a CustomType<bool>),
    #[serde(rename = "BuiltinV0TypeInteger")]
    Integer(&'a CustomType<i64>),
    #[serde(rename = "BuiltinV0TypeFloat")]
    Float(&'a CustomType<f64>),
    #[serde(rename = "BuiltinV0TypeString")]
    String(&'a CustomType<String>),
    #[serde(rename = "BuiltinV0TypeList")]
    List(&'a CustomType<Vec<Content>>),
    #[serde(rename = "BuiltinV0TypeMap")]
    Map(&'a CustomType<DashMap<(Identifier, Namespace), Content>>),
}

#[derive(Deserialize)]
enum CustomTypeVariantOwned {
    #[serde(rename = "BuiltinV0TypeBool")]
    Bool(CustomType<bool>),
    #[serde(rename = "BuiltinV0TypeInteger")]
    Integer(CustomType<i64>),
    #[serde(rename = "BuiltinV0TypeFloat")]
    Float(CustomType<f64>),
    #[serde(rename = "BuiltinV0TypeString")]
    String(CustomType<String>),
    #[serde(rename = "BuiltinV0TypeList")]
    List(CustomType<Vec<Content>>),
    #[serde(rename = "BuiltinV0TypeMap")]
    Map(CustomType<DashMap<(Identifier, Namespace), Content>>),
}

impl Serialize for CustomTypeVariant {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::BuiltinV0TypeNone => serializer.serialize_unit(),
            Self::BuiltinV0TypeBool(value) => {
                CustomTypeVariantRef::Bool(value).serialize(serializer)
            }
            Self::BuiltinV0TypeInteger(value) => {
                CustomTypeVariantRef::Integer(value).serialize(serializer)
            }
            Self::BuiltinV0TypeFloat(value) => {
                CustomTypeVariantRef::Float(value).serialize(serializer)
            }
            Self::BuiltinV0TypeString(value) => {
                CustomTypeVariantRef::String(value).serialize(serializer)
            }
            Self::BuiltinV0TypeList(value) => {
                CustomTypeVariantRef::List(value).serialize(serializer)
            }
            Self::BuiltinV0TypeMap(value) => CustomTypeVariantRef::Map(value).serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for CustomTypeVariant {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Repr {
            None(()),
            Value(CustomTypeVariantOwned),
        }

        match Repr::deserialize(deserializer)? {
            Repr::None(()) => Ok(Self::BuiltinV0TypeNone),
            Repr::Value(CustomTypeVariantOwned::Bool(value)) => Ok(Self::BuiltinV0TypeBool(value)),
            Repr::Value(CustomTypeVariantOwned::Integer(value)) => {
                Ok(Self::BuiltinV0TypeInteger(value))
            }
            Repr::Value(CustomTypeVariantOwned::Float(value)) => {
                Ok(Self::BuiltinV0TypeFloat(value))
            }
            Repr::Value(CustomTypeVariantOwned::String(value)) => {
                Ok(Self::BuiltinV0TypeString(value))
            }
            Repr::Value(CustomTypeVariantOwned::List(value)) => Ok(Self::BuiltinV0TypeList(value)),
            Repr::Value(CustomTypeVariantOwned::Map(value)) => Ok(Self::BuiltinV0TypeMap(value)),
        }
    }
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

/// A modification's registry identity and groups of lifecycle extensions.
///
/// The returned extension slices describe which implementations participate
/// in initialization, input-space generation, transitions, and other
/// extension points. The registry namespace identifies this modification;
/// duplicate namespaces cause loading conflicts.
pub trait ModificationSpecifications {
    /// Returns this modification's unique registry namespace.
    ///
    /// Names use `snake_case`; duplicate namespaces make registry loading fail.
    fn namespace(&self) -> Namespace;

    /// Initialization extensions registered by this modification.
    fn initializes(&self) -> &[&dyn Initialize];

    /// Input-space generation extensions registered by this modification.
    fn generate_input_spaces(&self) -> &[&dyn GenerateInputSpace];

    /// State transition extensions registered by this modification.
    fn transitions(&self) -> &[&dyn Transition];

    /// Other extensions registered by this modification.
    fn extensions(&self) -> &[&dyn Extension];
}

/// Shared ordering and dependency metadata for a modification extension.
///
/// These values describe an extension independently of any particular
/// [`State`] and should remain stable across calls.
pub trait Extension {
    /// Defines the phase in which this extension executes.
    ///
    /// Execution order by numeric priority:
    /// 1. Lower values run earlier.
    /// 2. priority < 0: pre-phase (runs before default)
    /// 3. priority = 0: default phase
    /// 4. priority > 0: post-phase (runs after default)
    /// - Priority determines execution order absolutely; dependencies never
    ///   reorder extensions across priorities.
    ///
    /// Result production:
    /// - State-transforming extensions receive the current state and return
    ///   a state for subsequent processing.
    /// - An extension may read or write any part of the state.
    /// - Preserving fields it does not intend to change is
    ///   RECOMMENDED for compatibility, but not enforced.
    /// - An extension may overwrite or discard changes made by earlier
    ///   extensions; this is the implementation author's
    ///   responsibility.
    fn priority(&self) -> i64;

    /// Returns the identifier used to distinguish this extension.
    fn identifier(&self) -> Identifier;

    /// Returns dependencies used to determine whether extensions may execute
    /// in parallel. Dependencies do not affect execution order, which always
    /// follows [`Self::priority`] absolutely.
    fn dependencies(&self) -> &[(Namespace, Identifier)];
}

/// Defines initialization behavior for a state.
pub trait Initialize: Extension {
    /// Returns the state produced by this initialization extension.
    fn initialize(&self, state: State) -> State;
}

/// Defines how a state and its input-space descriptions are processed together.
pub trait GenerateInputSpace: Extension {
    /// May update the state and entries in the provided input-space slice.
    fn generate_input_space(&self, state: State, input_space: &mut [InputSpace]) -> State;
}

/// Extension that applies a host-provided input to a state.
pub trait Transition: Extension {
    /// Returns the state produced by applying `input`.
    fn transition(&self, state: State, input: InputVariation) -> State;
}

/// An input-space description paired with its common contract.
pub struct InputSpace {
    /// Category-specific description of accepted input.
    pub space: InputSpaceVariation,
    /// Contract shared by all input-space categories.
    pub contract: InputSpaceCommonnessContract,
}

/// Category-specific portion of an [`InputSpace`].
pub enum InputSpaceVariation {
    /// An empty input-space category.
    Empty,
    /// A selection input.
    Select(InputSpaceSelectContract),
    /// A numeric input.
    Number(InputSpaceNumberContract),
    /// A text input.
    Text(InputSpaceTextContract),
    /// A custom structured input.
    Custom(InputSpaceCustomContract),
}

/// Common contract shared by every input-space category.
///
/// This type currently has no fields, so no common constraints are represented.
pub struct InputSpaceCommonnessContract {}

/// Contract details for a selection input space.
///
/// This type currently has no fields, so no selection constraints are represented.
pub struct InputSpaceSelectContract {}

/// Contract details for a numeric input space.
///
/// This type currently has no fields, so no numeric constraints are represented.
pub struct InputSpaceNumberContract {}

/// Contract details for a text input space.
///
/// This type currently has no fields, so no text constraints are represented.
pub struct InputSpaceTextContract {}

/// Contract details for a custom structured input space.
///
/// This type currently has no fields, so no custom-input constraints are represented.
pub struct InputSpaceCustomContract {}

/// Standard host-facing input representation passed into the runtime transition pipeline.
///
/// # Exclusions
/// - Runtime conversion rules to VM values are handled outside this crate.
pub enum InputVariation {
    /// Selection input represented by an unsigned value.
    Select(u64),
    /// Numeric input.
    Number(InputVariationNumber),
    /// Text input.
    Text(String),
    /// Custom structured input.
    Custom(InputVariationCustom),
}

/// Numeric variants supported by [`InputVariation`].
pub enum InputVariationNumber {
    /// Integer value.
    IntegerNumber(i64),
    /// Rational value represented by numerator and denominator.
    RationalNumber(i64, i64),
    /// Floating-point value.
    Float(f64),
    /// Complex value represented by real and imaginary components.
    ComplexNumber(i64, i64),
    ComplexFloat(f64, f64),
}

/// Custom structured input carrying `namespace:snake_case` tag labels and a typed payload.
pub struct InputVariationCustom {
    /// `namespace:snake_case` tag labels identifying the custom input's content.
    pub tag_content: Vec<String>,
    /// Recursively structured custom payload.
    pub value: InputVariationCustomValue,
}

/// Recursive payload variants for [`InputVariationCustom`].
pub enum InputVariationCustomValue {
    /// Boolean payload.
    Boolean(bool),
    /// Numeric payload.
    Number(InputVariationNumber),
    /// Text payload.
    Text(String),
    /// Ordered collection of nested values.
    Vector(Vec<Self>),
    /// String-keyed collection of nested values.
    Map(DashMap<String, Self>),
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::{CustomType, CustomTypeVariant};

    #[test]
    fn none_custom_type_serializes_with_required_header_and_null_content() {
        let value = serde_json::to_value(CustomType::null()).unwrap();

        assert_eq!(
            value["kind_tags"],
            json!([{
                "tag_identifier": "builtin_v0",
                "tag_namespace": "none",
                "sub_tag": {}
            }])
        );
        assert_eq!(value["content_tags"], json!([]));
        assert_eq!(value["kind_identifier"], "builtin_v0");
        assert_eq!(value["kind_namespace"], "none");
        assert_eq!(value["content"], Value::Null);
    }

    #[test]
    fn none_custom_type_deserializes_with_required_header() {
        let value = serde_json::to_value(CustomType::null()).unwrap();
        let deserialized: CustomType<CustomTypeVariant> = serde_json::from_value(value).unwrap();

        assert!(matches!(
            deserialized.content,
            CustomTypeVariant::BuiltinV0TypeNone
        ));
    }

    #[test]
    fn none_variant_rejects_invalid_headers_and_non_null_content() {
        let valid = serde_json::to_value(CustomType::null()).unwrap();

        for (field, invalid_value) in [
            ("kind_tags", json!([])),
            ("content_tags", json!([{}])),
            ("kind_identifier", json!("other")),
            ("kind_namespace", json!("other")),
            ("content", json!("BuiltinV0TypeNone")),
            ("unexpected_header_field", json!(true)),
        ] {
            let mut invalid = valid.clone();
            invalid[field] = invalid_value;

            assert!(
                serde_json::from_value::<CustomType<CustomTypeVariant>>(invalid).is_err(),
                "expected invalid field `{field}` to be rejected"
            );
        }
    }

    #[test]
    fn none_variant_serializes_as_null_when_used_without_its_header() {
        assert_eq!(
            serde_json::to_value(CustomTypeVariant::BuiltinV0TypeNone).unwrap(),
            Value::Null
        );
        assert!(matches!(
            serde_json::from_value::<CustomTypeVariant>(Value::Null).unwrap(),
            CustomTypeVariant::BuiltinV0TypeNone
        ));
    }

    #[test]
    fn other_custom_type_variants_keep_their_externally_tagged_format() {
        let value = json!({
            "BuiltinV0TypeBool": {
                "kind_tags": [],
                "content_tags": [],
                "kind_identifier": "custom",
                "kind_namespace": "bool",
                "content": true
            }
        });
        let variant: CustomTypeVariant = serde_json::from_value(value.clone()).unwrap();

        assert_eq!(serde_json::to_value(variant).unwrap(), value);
    }
}
