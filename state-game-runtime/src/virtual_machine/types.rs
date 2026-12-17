//! VM type representations, interners, generic parameters, and runtime values.
//!
//! # Intent
//! Separates pre-lowering [`TypeExpression`] nodes (which may include generics)
//! from post-lowering [`ConcreteType`] nodes using interner identifiers to avoid arena
//! lifetimes while keeping `Copy`/`Eq`/`Hash` lightweight.
//!
//! # Constraints
//! - [`GenericTypeIdentifier`] and [`NonGenericTypeIdentifier`] are meaningful
//!   only relative to the interner instance that created them.
//! - [`RuntimeValue`] typed accessors assume static type verification succeeded
//!   and return a structured mismatch when an accessor receives the wrong variant.

/// Immutable vector with structural sharing, used for persistent VM values.
pub mod persistent_vector;

use std::{
    cmp::Ordering,
    collections::{BTreeMap, HashMap},
    sync::Arc,
};

use self::persistent_vector::PersistentVector;
use super::instruction::InstructionTypeMaker;

/// Primitive scalar types supported directly by VM literals and instructions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PrimitiveType {
    /// Represents only the empty unit value and carries no payload.
    /// `Instruction::Bind` accepts only `Literal::Unit` for this type.
    Unit,
    /// Represents only a 64-bit signed integer (`i64`).
    /// It is not implicitly converted to other scalar types such as floats or strings.
    Integer,
    /// Represents only a 64-bit floating-point value (`f64`).
    /// `Instruction::Bind` accepts only `Literal::Float` for this type.
    Float,
    /// Represents only an immutable UTF-8 string (`Arc<str>`).
    /// In-place mutation is not allowed, and character indexing uses Unicode scalar values (`char`), not bytes.
    String,
    /// Represents a single Unicode scalar value (`char`).
    /// It cannot store multiple characters or an empty string.
    Character,
    /// Represents a Boolean value (`true` or `false`).
    /// The condition slot of `Instruction::ConditionalJump` must have type `Boolean`.
    Boolean,
}

/// Formal generic parameter identifier used in [`TypeExpression::Generic`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct GenericIdentifier(pub u64);

/// Interner-local identifier for a [`TypeExpression`] node that may contain generics.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct GenericTypeIdentifier(pub u64);

/// Interner-local identifier for a fully concrete [`ConcreteType`] node.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct NonGenericTypeIdentifier(pub u64);

/// Pre-lowering type expression that may reference generic parameters.
///
/// # Constraints
/// - Nested compound types store [`GenericTypeIdentifier`] keys owned by a
///   [`GenericTypeInterner`].
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum TypeExpression {
    /// Wraps a scalar primitive type and has no inner type parameters.
    Primitive(PrimitiveType),
    /// A symbolic generic parameter used before lowering.
    /// `TypeInference` must replace it with a concrete type before execution; it cannot appear in [`ConcreteType`].
    Generic(GenericIdentifier),
    /// A homogeneous variable-length sequence that supports only one element type.
    /// Every element must use the same inner type (`GenericTypeIdentifier`).
    Vector(GenericTypeIdentifier),
    /// Represents an optional value (`Some` or `None`) with one inner type.
    /// The inner type cannot vary with the value's state.
    Option(GenericTypeIdentifier),
    /// Fixes one type for each of the success (`ok`) and error (`error`) branches.
    /// A value represents exactly one branch, either `Ok` or `Err`.
    Result {
        ok: GenericTypeIdentifier,
        error: GenericTypeIdentifier,
    },
    /// A homogeneous key-value collection with one key type and one value type.
    /// A map cannot mix different key types or different value types.
    Map {
        key: GenericTypeIdentifier,
        value: GenericTypeIdentifier,
    },
    /// A heterogeneous collection with a fixed length and a distinct type at each index.
    /// Its length is fixed by the type and cannot change dynamically.
    /// Each position can store only a value matching the type declared for that index.
    Tuple(Vec<GenericTypeIdentifier>),
}

/// Fully concrete VM type containing no unresolved generic parameters.
///
/// # Constraints
/// - Nested compound types store [`NonGenericTypeIdentifier`] keys owned by a
///   [`ConcreteTypeInterner`].
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ConcreteType {
    /// A scalar primitive type with all generics resolved.
    Primitive(PrimitiveType),
    /// A homogeneous structure with only one element type.
    /// Every element must use the same concrete type (`NonGenericTypeIdentifier`).
    Vector(NonGenericTypeIdentifier),
    /// Supports one concrete inner type; `Some` and `None` cannot have different types.
    Option(NonGenericTypeIdentifier),
    /// Fixes one concrete type for each success (`ok`) and error (`error`) branch.
    /// It cannot contain values outside those two declared types.
    Result {
        ok: NonGenericTypeIdentifier,
        error: NonGenericTypeIdentifier,
    },
    /// A homogeneous key-value structure with one concrete key type and one concrete value type.
    /// A map cannot mix different key or value types.
    Map {
        key: NonGenericTypeIdentifier,
        value: NonGenericTypeIdentifier,
    },
    /// A fixed-length heterogeneous structure that can use a different concrete type at each index.
    /// Values read from or written to an index must match that position's concrete type.
    /// Static verification rejects indices outside the declared length.
    Tuple(Vec<NonGenericTypeIdentifier>),
}

impl InstructionTypeMaker for TypeExpression {}

impl InstructionTypeMaker for ConcreteType {}

/// Deduplicating interner mapping [`TypeExpression`] trees to [`GenericTypeIdentifier`].
///
/// # Contract
/// - Assigned identifiers are dense indices into `types` and remain valid for the
///   lifetime of this interner instance (append-only; entries are never removed).
#[derive(Debug, Default, Clone)]
pub struct GenericTypeInterner {
    types: Vec<TypeExpression>,
    map: HashMap<TypeExpression, GenericTypeIdentifier>,
}

impl GenericTypeInterner {
    /// Creates an empty [`GenericTypeInterner`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Interns `expression_type`, returning its existing or newly assigned identifier.
    pub fn intern(&mut self, expression_type: TypeExpression) -> GenericTypeIdentifier {
        if let Some(identifier) = self.map.get(&expression_type) {
            return *identifier;
        }
        let identifier = GenericTypeIdentifier(self.types.len() as u64);
        self.types.push(expression_type.clone());
        self.map.insert(expression_type, identifier);
        identifier
    }

    /// Looks up the [`TypeExpression`] associated with `identifier`, if present.
    pub fn get(&self, identifier: GenericTypeIdentifier) -> Option<&TypeExpression> {
        self.types.get(identifier.0 as usize)
    }
}

/// Deduplicating interner mapping [`ConcreteType`] trees to [`NonGenericTypeIdentifier`].
///
/// # Contract
/// - Assigned identifiers are dense append-only indices valid within this interner.
#[derive(Debug, Default, Clone)]
pub struct ConcreteTypeInterner {
    types: Vec<ConcreteType>,
    map: HashMap<ConcreteType, NonGenericTypeIdentifier>,
}

impl ConcreteTypeInterner {
    /// Creates an empty [`ConcreteTypeInterner`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Interns `concrete_type`, returning its existing or newly assigned identifier.
    pub fn intern(&mut self, concrete_type: ConcreteType) -> NonGenericTypeIdentifier {
        if let Some(identifier) = self.map.get(&concrete_type) {
            return *identifier;
        }
        let identifier = NonGenericTypeIdentifier(self.types.len() as u64);
        self.types.push(concrete_type.clone());
        self.map.insert(concrete_type, identifier);
        identifier
    }

    /// Looks up the [`ConcreteType`] associated with `identifier`, if present.
    pub fn get(&self, identifier: NonGenericTypeIdentifier) -> Option<&ConcreteType> {
        self.types.get(identifier.0 as usize)
    }
}

fn intern_concrete_as_expression(
    identifier: NonGenericTypeIdentifier,
    concrete_interner: &ConcreteTypeInterner,
    generic_interner: &mut GenericTypeInterner,
) -> GenericTypeIdentifier {
    let concrete_type = concrete_interner
        .get(identifier)
        .cloned()
        .unwrap_or(ConcreteType::Primitive(PrimitiveType::Unit));
    let type_expression =
        concrete_to_expression(&concrete_type, concrete_interner, generic_interner);
    generic_interner.intern(type_expression)
}

/// Converts a [`ConcreteType`] into an equivalent [`TypeExpression`], registering
/// nested nodes in `generic_interner`.
///
/// # Assumptions
/// - Nested identifiers in `concrete_type` belong to `concrete_interner`; dangling
///   identifiers fall back to `PrimitiveType::Unit`.
pub(super) fn concrete_to_expression(
    concrete_type: &ConcreteType,
    concrete_interner: &ConcreteTypeInterner,
    generic_interner: &mut GenericTypeInterner,
) -> TypeExpression {
    match concrete_type {
        ConcreteType::Primitive(primitive_type) => TypeExpression::Primitive(*primitive_type),
        ConcreteType::Vector(inner_identifier) => TypeExpression::Vector(
            intern_concrete_as_expression(*inner_identifier, concrete_interner, generic_interner),
        ),
        ConcreteType::Option(inner_identifier) => TypeExpression::Option(
            intern_concrete_as_expression(*inner_identifier, concrete_interner, generic_interner),
        ),
        ConcreteType::Result {
            ok: ok_identifier,
            error: error_identifier,
        } => TypeExpression::Result {
            ok: intern_concrete_as_expression(*ok_identifier, concrete_interner, generic_interner),
            error: intern_concrete_as_expression(
                *error_identifier,
                concrete_interner,
                generic_interner,
            ),
        },
        ConcreteType::Map {
            key: key_identifier,
            value: value_identifier,
        } => TypeExpression::Map {
            key: intern_concrete_as_expression(
                *key_identifier,
                concrete_interner,
                generic_interner,
            ),
            value: intern_concrete_as_expression(
                *value_identifier,
                concrete_interner,
                generic_interner,
            ),
        },
        ConcreteType::Tuple(elements) => TypeExpression::Tuple(
            elements
                .iter()
                .map(|element_identifier| {
                    intern_concrete_as_expression(
                        *element_identifier,
                        concrete_interner,
                        generic_interner,
                    )
                })
                .collect(),
        ),
    }
}

/// Kind of a formal [`GenericParameter`].
///
/// # Exclusions
/// - Non-type generic parameters (such as const or lifetime generics) are not modeled.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) enum GenericKind {
    Type,
}

/// Constraint predicate placeholder on a [`GenericParameter`].
///
/// # Exclusions
/// - Trait/capability constraints are not yet enforced during inference or verification.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) enum Constraint {
    None,
}

/// Formal generic parameter declaration in a built-in function signature.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct GenericParameter {
    pub(super) identifier: GenericIdentifier,
    pub(super) kind: GenericKind,
    pub(super) constraints: &'static [Constraint],
}

/// Canonical comparable key wrapper around [`RuntimeValue`] used by [`RuntimeValue::Map`].
///
/// # Constraints
/// - Establishes a deterministic total ordering (`Ord` + `Eq`) across all
///   [`RuntimeValue`] variants (`-0.0` normalized to `+0.0`, `f64::total_cmp` for floats,
///   lexicographical comparison for compound collections) so map lookups and `MapKeys`
///   iteration order remain deterministic.
#[derive(Clone, Debug)]
pub struct MapKey(pub Arc<RuntimeValue>);

impl PartialEq for MapKey {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for MapKey {}

impl PartialOrd for MapKey {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for MapKey {
    fn cmp(&self, other: &Self) -> Ordering {
        cmp_runtime_value(&self.0, &other.0)
    }
}

fn runtime_value_rank(value: &RuntimeValue) -> u8 {
    match value {
        RuntimeValue::Uninitialized => 0,
        RuntimeValue::Unit => 1,
        RuntimeValue::Boolean(_) => 2,
        RuntimeValue::Integer(_) => 3,
        RuntimeValue::Float(_) => 4,
        RuntimeValue::Character(_) => 5,
        RuntimeValue::String(_) => 6,
        RuntimeValue::Vector(_) => 7,
        RuntimeValue::Option(_) => 8,
        RuntimeValue::Result(_) => 9,
        RuntimeValue::Map(_) => 10,
        RuntimeValue::Tuple(_) => 11,
    }
}

fn normalize_float_for_key(value: f64) -> f64 {
    if value == 0.0 { 0.0 } else { value }
}

fn cmp_optional_runtime_value(
    lhs: Option<&Arc<RuntimeValue>>,
    rhs: Option<&Arc<RuntimeValue>>,
) -> Ordering {
    match (lhs, rhs) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Less,
        (Some(_), None) => Ordering::Greater,
        (Some(left), Some(right)) => cmp_runtime_value(left, right),
    }
}

fn cmp_runtime_value(lhs: &RuntimeValue, rhs: &RuntimeValue) -> Ordering {
    let left_rank = runtime_value_rank(lhs);
    let right_rank = runtime_value_rank(rhs);
    if left_rank != right_rank {
        return left_rank.cmp(&right_rank);
    }

    match (lhs, rhs) {
        (RuntimeValue::Uninitialized, RuntimeValue::Uninitialized)
        | (RuntimeValue::Unit, RuntimeValue::Unit) => Ordering::Equal,
        (RuntimeValue::Boolean(left), RuntimeValue::Boolean(right)) => left.cmp(right),
        (RuntimeValue::Integer(left), RuntimeValue::Integer(right)) => left.cmp(right),
        (RuntimeValue::Float(left), RuntimeValue::Float(right)) => {
            normalize_float_for_key(*left).total_cmp(&normalize_float_for_key(*right))
        }
        (RuntimeValue::Character(left), RuntimeValue::Character(right)) => left.cmp(right),
        (RuntimeValue::String(left), RuntimeValue::String(right)) => left.cmp(right),
        (RuntimeValue::Vector(left), RuntimeValue::Vector(right)) => {
            for (left_item, right_item) in left.iter().zip(right.iter()) {
                let ordering = cmp_runtime_value(&left_item, &right_item);
                if ordering != Ordering::Equal {
                    return ordering;
                }
            }
            left.len().cmp(&right.len())
        }
        (RuntimeValue::Option(left), RuntimeValue::Option(right)) => {
            cmp_optional_runtime_value(left.as_ref(), right.as_ref())
        }
        (RuntimeValue::Result(left), RuntimeValue::Result(right)) => match (left, right) {
            (Ok(left_ok), Ok(right_ok)) => cmp_runtime_value(left_ok, right_ok),
            (Ok(_), Err(_)) => Ordering::Less,
            (Err(_), Ok(_)) => Ordering::Greater,
            (Err(left_err), Err(right_err)) => cmp_runtime_value(left_err, right_err),
        },
        (RuntimeValue::Map(left), RuntimeValue::Map(right)) => {
            for ((left_key, left_value), (right_key, right_value)) in left.iter().zip(right.iter())
            {
                let key_ordering = left_key.cmp(right_key);
                if key_ordering != Ordering::Equal {
                    return key_ordering;
                }
                let value_ordering = cmp_runtime_value(left_value, right_value);
                if value_ordering != Ordering::Equal {
                    return value_ordering;
                }
            }
            left.len().cmp(&right.len())
        }
        (RuntimeValue::Tuple(left), RuntimeValue::Tuple(right)) => {
            for (left_item, right_item) in left.iter().zip(right.iter()) {
                let ordering = cmp_optional_runtime_value(left_item.as_ref(), right_item.as_ref());
                if ordering != Ordering::Equal {
                    return ordering;
                }
            }
            left.len().cmp(&right.len())
        }
        _ => Ordering::Equal,
    }
}

/// Tagged dynamic value stored inside VM slots, input/output vectors, and global memory.
///
/// # Contract
/// - Unwritten slots start as [`RuntimeValue::Uninitialized`].
/// - Compound values use immutable/shared handles (`Arc`, [`PersistentVector`])
///   so slot copies remain shallow.
#[derive(Clone, Debug)]
pub enum RuntimeValue {
    /// An uninitialized slot with no value written yet.
    /// It cannot be read as a valid value; a statically addressed read indicates a verifier bug.
    Uninitialized,

    /// The empty unit value corresponding to [`PrimitiveType::Unit`].
    Unit,
    /// An `i64` value corresponding to [`PrimitiveType::Integer`].
    Integer(i64),
    /// An `f64` value corresponding to [`PrimitiveType::Float`].
    Float(f64),
    /// A `bool` value corresponding to [`PrimitiveType::Boolean`].
    Boolean(bool),
    /// A `char` value corresponding to [`PrimitiveType::Character`].
    Character(char),
    /// An immutable `Arc<str>` string corresponding to [`PrimitiveType::String`].
    String(Arc<str>),

    /// An immutable homogeneous vector corresponding to [`ConcreteType::Vector`].
    /// Every element must satisfy the same concrete type contract.
    Vector(PersistentVector<Self>),
    /// An optional value corresponding to [`ConcreteType::Option`]; a `Some` value must use the declared inner type.
    Option(Option<Arc<Self>>),
    /// A result value corresponding to [`ConcreteType::Result`]; `Ok` and `Err` must use their declared concrete types.
    Result(Result<Arc<Self>, Arc<Self>>),
    /// An immutable associative map (`Arc<BTreeMap<MapKey, Arc<Self>>>`) corresponding to [`ConcreteType::Map`].
    /// All keys and values must use their declared types, and key order is deterministic.
    Map(Arc<BTreeMap<MapKey, Arc<Self>>>),
    /// An immutable fixed-length heterogeneous tuple corresponding to [`ConcreteType::Tuple`].
    /// Every position is `None` immediately after `TupleNew`; each position accepts only its declared type.
    /// Reading an empty position with `TupleGet` raises a runtime trap.
    Tuple(Arc<[Option<Arc<Self>>]>),
}

impl RuntimeValue {
    fn type_mismatch(&self, expected: &'static str) -> RuntimeValueTypeMismatch {
        RuntimeValueTypeMismatch {
            expected,
            found: self.kind_name(),
        }
    }

    pub(crate) fn kind_name(&self) -> &'static str {
        match self {
            Self::Uninitialized => "Uninitialized",
            Self::Unit => "Unit",
            Self::Integer(_) => "Integer",
            Self::Float(_) => "Float",
            Self::Boolean(_) => "Boolean",
            Self::Character(_) => "Character",
            Self::String(_) => "String",
            Self::Vector(_) => "Vector",
            Self::Option(_) => "Option",
            Self::Result(_) => "Result",
            Self::Map(_) => "Map",
            Self::Tuple(_) => "Tuple",
        }
    }

    /// Extracts the inner `i64`, returning a type mismatch instead of panicking.
    pub fn integer(&self) -> Result<&i64, RuntimeValueTypeMismatch> {
        match self {
            Self::Integer(integer) => Ok(integer),
            _ => Err(self.type_mismatch("Integer")),
        }
    }

    /// Extracts the inner `f64`, returning a type mismatch instead of panicking.
    pub fn float(&self) -> Result<&f64, RuntimeValueTypeMismatch> {
        match self {
            Self::Float(float) => Ok(float),
            _ => Err(self.type_mismatch("Float")),
        }
    }

    /// Extracts the inner `bool`, returning a type mismatch instead of panicking.
    pub fn boolean(&self) -> Result<&bool, RuntimeValueTypeMismatch> {
        match self {
            Self::Boolean(boolean) => Ok(boolean),
            _ => Err(self.type_mismatch("Boolean")),
        }
    }

    /// Extracts the inner `char`, returning a type mismatch instead of panicking.
    pub fn character(&self) -> Result<&char, RuntimeValueTypeMismatch> {
        match self {
            Self::Character(character) => Ok(character),
            _ => Err(self.type_mismatch("Character")),
        }
    }

    /// Extracts the inner `Arc<str>`, returning a type mismatch instead of panicking.
    pub fn string(&self) -> Result<&Arc<str>, RuntimeValueTypeMismatch> {
        match self {
            Self::String(string) => Ok(string),
            _ => Err(self.type_mismatch("String")),
        }
    }

    /// Extracts the inner `PersistentVector`, returning a type mismatch instead of panicking.
    pub fn vector(&self) -> Result<&PersistentVector<Self>, RuntimeValueTypeMismatch> {
        match self {
            Self::Vector(vector) => Ok(vector),
            _ => Err(self.type_mismatch("Vector")),
        }
    }

    /// Extracts the inner `Option`, returning a type mismatch instead of panicking.
    pub fn option(&self) -> Result<&Option<Arc<Self>>, RuntimeValueTypeMismatch> {
        match self {
            Self::Option(option) => Ok(option),
            _ => Err(self.type_mismatch("Option")),
        }
    }

    /// Extracts the inner `Result`, returning a type mismatch instead of panicking.
    pub fn result(&self) -> Result<&Result<Arc<Self>, Arc<Self>>, RuntimeValueTypeMismatch> {
        match self {
            Self::Result(result) => Ok(result),
            _ => Err(self.type_mismatch("Result")),
        }
    }

    /// Extracts the inner `Map`, returning a type mismatch instead of panicking.
    pub fn map(&self) -> Result<&Arc<BTreeMap<MapKey, Arc<Self>>>, RuntimeValueTypeMismatch> {
        match self {
            Self::Map(map) => Ok(map),
            _ => Err(self.type_mismatch("Map")),
        }
    }

    /// Extracts the inner `Tuple`, returning a type mismatch instead of panicking.
    pub fn tuple(&self) -> Result<&Arc<[Option<Arc<Self>>]>, RuntimeValueTypeMismatch> {
        match self {
            Self::Tuple(tuple) => Ok(tuple),
            _ => Err(self.type_mismatch("Tuple")),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuntimeValueTypeMismatch {
    pub expected: &'static str,
    pub found: &'static str,
}
