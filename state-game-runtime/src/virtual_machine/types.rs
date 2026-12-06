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
//!   and panic via `unreachable!()` on type mismatches.

pub mod persistent_vector;

use std::collections::HashMap;
use std::sync::Arc;

use self::persistent_vector::PersistentVector;
use super::instruction::InstructionTypeMaker;

/// Primitive scalar types supported directly by VM literals and instructions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum PrimitiveType {
    Unit,
    Integer,
    Float,
    String,
    Character,
    Boolean,
}

/// Formal generic parameter identifier used in [`TypeExpression::Generic`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct GenericIdentifier(pub(super) u64);

/// Interner-local identifier for a [`TypeExpression`] node that may contain generics.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct GenericTypeIdentifier(pub(super) u64);

/// Interner-local identifier for a fully concrete [`ConcreteType`] node.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct NonGenericTypeIdentifier(pub(super) u64);

/// Pre-lowering type expression that may reference generic parameters.
///
/// # Constraints
/// - Nested compound types store [`GenericTypeIdentifier`] keys owned by a
///   [`GenericTypeInterner`].
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) enum TypeExpression {
    Primitive(PrimitiveType),
    Generic(GenericIdentifier),
    Vector(GenericTypeIdentifier),
    Option(GenericTypeIdentifier),
    Result {
        ok: GenericTypeIdentifier,
        error: GenericTypeIdentifier,
    },
}

/// Fully concrete VM type containing no unresolved generic parameters.
///
/// # Constraints
/// - Nested compound types store [`NonGenericTypeIdentifier`] keys owned by a
///   [`ConcreteTypeInterner`].
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) enum ConcreteType {
    Primitive(PrimitiveType),
    Vector(NonGenericTypeIdentifier),
    Option(NonGenericTypeIdentifier),
    Result {
        ok: NonGenericTypeIdentifier,
        error: NonGenericTypeIdentifier,
    },
}

impl InstructionTypeMaker for TypeExpression {}

impl InstructionTypeMaker for ConcreteType {}

/// Deduplicating interner mapping [`TypeExpression`] trees to [`GenericTypeIdentifier`].
///
/// # Contract
/// - Assigned identifiers are dense indices into `types` and remain valid for the
///   lifetime of this interner instance (append-only; entries are never removed).
#[derive(Debug, Default, Clone)]
pub(super) struct GenericTypeInterner {
    types: Vec<TypeExpression>,
    map: HashMap<TypeExpression, GenericTypeIdentifier>,
}

impl GenericTypeInterner {
    /// Creates an empty [`GenericTypeInterner`].
    pub(super) fn new() -> Self {
        Self::default()
    }

    /// Interns `expression_type`, returning its existing or newly assigned identifier.
    pub(super) fn intern(&mut self, expression_type: TypeExpression) -> GenericTypeIdentifier {
        if let Some(identifier) = self.map.get(&expression_type) {
            return *identifier;
        }
        let identifier = GenericTypeIdentifier(self.types.len() as u64);
        self.types.push(expression_type.clone());
        self.map.insert(expression_type, identifier);
        identifier
    }

    /// Looks up the [`TypeExpression`] associated with `identifier`, if present.
    pub(super) fn get(&self, identifier: GenericTypeIdentifier) -> Option<&TypeExpression> {
        self.types.get(identifier.0 as usize)
    }
}

/// Deduplicating interner mapping [`ConcreteType`] trees to [`NonGenericTypeIdentifier`].
///
/// # Contract
/// - Assigned identifiers are dense append-only indices valid within this interner.
#[derive(Debug, Default, Clone)]
pub(super) struct ConcreteTypeInterner {
    types: Vec<ConcreteType>,
    map: HashMap<ConcreteType, NonGenericTypeIdentifier>,
}

impl ConcreteTypeInterner {
    /// Creates an empty [`ConcreteTypeInterner`].
    pub(super) fn new() -> Self {
        Self::default()
    }

    /// Interns `concrete_type`, returning its existing or newly assigned identifier.
    pub(super) fn intern(&mut self, concrete_type: ConcreteType) -> NonGenericTypeIdentifier {
        if let Some(identifier) = self.map.get(&concrete_type) {
            return *identifier;
        }
        let identifier = NonGenericTypeIdentifier(self.types.len() as u64);
        self.types.push(concrete_type.clone());
        self.map.insert(concrete_type, identifier);
        identifier
    }

    /// Looks up the [`ConcreteType`] associated with `identifier`, if present.
    pub(super) fn get(&self, identifier: NonGenericTypeIdentifier) -> Option<&ConcreteType> {
        self.types.get(identifier.0 as usize)
    }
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
        ConcreteType::Vector(inner_identifier) => {
            let inner_concrete_type = concrete_interner
                .get(*inner_identifier)
                .cloned()
                .unwrap_or(ConcreteType::Primitive(PrimitiveType::Unit));
            let inner_type_expression =
                concrete_to_expression(&inner_concrete_type, concrete_interner, generic_interner);
            let generic_identifier = generic_interner.intern(inner_type_expression);
            TypeExpression::Vector(generic_identifier)
        }
        ConcreteType::Option(inner_identifier) => {
            let inner_concrete_type = concrete_interner
                .get(*inner_identifier)
                .cloned()
                .unwrap_or(ConcreteType::Primitive(PrimitiveType::Unit));
            let inner_type_expression =
                concrete_to_expression(&inner_concrete_type, concrete_interner, generic_interner);
            let generic_identifier = generic_interner.intern(inner_type_expression);
            TypeExpression::Option(generic_identifier)
        }
        ConcreteType::Result {
            ok: ok_identifier,
            error: error_identifier,
        } => {
            let ok_concrete_type = concrete_interner
                .get(*ok_identifier)
                .cloned()
                .unwrap_or(ConcreteType::Primitive(PrimitiveType::Unit));
            let error_concrete_type = concrete_interner
                .get(*error_identifier)
                .cloned()
                .unwrap_or(ConcreteType::Primitive(PrimitiveType::Unit));
            let ok_type_expression =
                concrete_to_expression(&ok_concrete_type, concrete_interner, generic_interner);
            let error_type_expression =
                concrete_to_expression(&error_concrete_type, concrete_interner, generic_interner);
            let ok_generic_identifier = generic_interner.intern(ok_type_expression);
            let error_generic_identifier = generic_interner.intern(error_type_expression);
            TypeExpression::Result {
                ok: ok_generic_identifier,
                error: error_generic_identifier,
            }
        }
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

/// Tagged dynamic value stored inside VM slots, input/output vectors, and global memory.
///
/// # Contract
/// - Unwritten slots start as [`RuntimeValue::Uninitialized`].
/// - Compound values use immutable/shared handles (`Arc`, [`PersistentVector`])
///   so slot copies remain shallow.
#[derive(Clone, Debug)]
pub(super) enum RuntimeValue {
    Uninitialized,

    Unit,
    Integer(i64),
    Float(f64),
    Boolean(bool),
    Character(char),
    String(Arc<str>),

    Vector(PersistentVector<Self>),

    Option(Option<Arc<Self>>),

    Result(Result<Arc<Self>, Arc<Self>>),
}

impl RuntimeValue {
    /// Extracts the inner `i64`.
    ///
    /// # Assumptions
    /// - Static verification already established this value is `Integer` and
    ///   slot reads already filtered out `Uninitialized`. Panics via
    ///   `unreachable!()` otherwise.
    pub(super) fn integer(&self) -> &i64 {
        let Self::Integer(integer) = self else {
            unreachable!()
        };
        integer
    }

    /// Extracts the inner `f64` (assumes verified `Float`; panics otherwise).
    pub(super) fn float(&self) -> &f64 {
        let Self::Float(float) = self else {
            unreachable!()
        };
        float
    }

    /// Extracts the inner `bool` (assumes verified `Boolean`; panics otherwise).
    pub(super) fn boolean(&self) -> &bool {
        let Self::Boolean(boolean) = self else {
            unreachable!()
        };
        boolean
    }

    /// Extracts the inner `char` (assumes verified `Character`; panics otherwise).
    pub(super) fn character(&self) -> &char {
        let Self::Character(character) = self else {
            unreachable!()
        };
        character
    }

    /// Extracts the inner `Arc<str>` (assumes verified `String`; panics otherwise).
    pub(super) fn string(&self) -> &Arc<str> {
        let Self::String(string) = self else {
            unreachable!()
        };
        string
    }

    /// Extracts the inner `PersistentVector` (assumes verified `Vector`; panics otherwise).
    pub(super) fn vector(&self) -> &PersistentVector<Self> {
        let Self::Vector(vector) = self else {
            unreachable!()
        };
        vector
    }

    /// Extracts the inner `Option` (assumes verified `Option`; panics otherwise).
    pub(super) fn option(&self) -> &Option<Arc<Self>> {
        let Self::Option(option) = self else {
            unreachable!()
        };
        option
    }

    /// Extracts the inner `Result` (assumes verified `Result`; panics otherwise).
    pub(super) fn result(&self) -> &Result<Arc<Self>, Arc<Self>> {
        let Self::Result(result) = self else {
            unreachable!()
        };
        result
    }
}
