mod iter;
mod node_kind;

use std::{
    fmt::{Debug, Formatter},
    sync::Arc,
};

use delegate::delegate;

use self::{
    iter::Iter,
    node_kind::{BranchNode, LeafNode, NodeArray},
};

/// Branching factor for [`PersistentVector`] leaf and internal branch nodes.
const NODE_CAPACITY: usize = 32;

/// An invalid index supplied to a persistent-vector operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PersistentVectorError {
    IndexOutOfBounds { index: usize, len: usize },
    LengthOutOfBounds { length: usize, len: usize },
}

impl std::fmt::Display for PersistentVectorError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::IndexOutOfBounds { index, len } => write!(
                formatter,
                "index {index} is out of bounds for a vector of length {len}"
            ),
            Self::LengthOutOfBounds { length, len } => write!(
                formatter,
                "truncate length {length} exceeds vector length {len}"
            ),
        }
    }
}

impl std::error::Error for PersistentVectorError {}

/// Default 32-way persistent vector using structural sharing via `Arc`.
pub struct PersistentVector<T: ?Sized> {
    inner: PersistentVectorInner<T, NODE_CAPACITY>,
}

impl<T: ?Sized> PersistentVector<T> {
    /// Creates an empty persistent vector.
    #[inline]
    pub const fn new() -> Self {
        Self {
            inner: PersistentVectorInner::new(),
        }
    }

    /// Returns a vector containing this vector followed by `other`.
    ///
    /// Existing nodes from `self` remain shared; elements from `other` are
    /// appended using the persistent push path.
    pub fn append(&self, other: &Self) -> Self {
        Self {
            inner: self.inner.append(&other.inner),
        }
    }

    delegate! {
        to self.inner {
            /// Returns the number of elements in the vector.
            pub const fn len(&self) -> usize;
            /// Returns the height of the vector's radix tree.
            pub const fn height(&self) -> usize;
            /// Returns the maximum number of elements representable at the current height.
            pub fn capacity(&self) -> usize;
            /// Returns whether the vector contains no elements.
            pub const fn is_empty(&self) -> bool;

            /// Returns the first element, if present.
            pub fn first(&self) -> Option<Arc<T>>;
            /// Returns the last element, if present.
            pub fn last(&self) -> Option<Arc<T>>;
            /// Returns the element at `index`, if present.
            /// Runs in O(log n) time.
            pub fn get(&self, index: usize) -> Option<Arc<T>>;

            /// Returns an iterator over the elements in index order.
            pub fn iter(&self) -> Iter<T, NODE_CAPACITY>;
        }
    }

    delegate! {
        to self.inner {
            /// Returns whether the vector contains `value`.
            pub fn contains(&self, value: &T) -> bool
            where
                T: PartialEq;
        }
    }

    delegate! {
        to self.inner {
            #[expr($.map(Self::from))]
            /// Returns a vector containing only the first `length` elements.
            ///
            /// # Errors
            /// Returns an error if `length` exceeds the vector length.
            pub fn truncate(&self, length: usize) -> Result<Self, PersistentVectorError>;

            #[expr(Self::from($))]
            /// Returns an empty vector.
            pub fn clear(&self) -> Self;

            #[expr(Self::from($))]
            /// Returns a vector with `value` appended.
            /// Runs in O(log n) time by copying the rightmost path.
            pub fn push(&self, value: Arc<T>) -> Self;

            #[expr($.map(Self::from))]
            /// Returns a vector with the element at `index` removed.
            ///
            /// Rebuilds the vector in O(n) time.
            ///
            /// # Errors
            /// Returns an error if `index` is outside the vector.
            pub fn remove(&self, index: usize) -> Result<Self, PersistentVectorError>;

            #[expr(Self::from($))]
            /// Returns a sorted copy of the vector.
            pub fn sort(&self) -> Self
            where
                T: Ord;

            #[expr(Self::from($))]
            /// Returns an unstable-sorted copy of the vector.
            pub fn sort_unstable(&self) -> Self
            where
                T: Ord;

            #[expr(Self::from($))]
            /// Returns a copy sorted using `compare`.
            pub fn sort_by<F>(&self, compare: F) -> Self
            where
                F: FnMut(&T, &T) -> std::cmp::Ordering;

            #[expr(Self::from($))]
            /// Returns an unstable-sorted copy using `compare`.
            pub fn sort_unstable_by<F>(&self, compare: F) -> Self
            where
                F: FnMut(&T, &T) -> std::cmp::Ordering;

            #[expr(Self::from($))]
            /// Returns a copy sorted by the key produced by `key_function`.
            pub fn sort_by_key<K, F>(&self, key_function: F) -> Self
            where
                F: FnMut(&T) -> K,
                K: Ord;

            #[expr(Self::from($))]
            /// Returns an unstable-sorted copy by the key produced by `key_function`.
            pub fn sort_unstable_by_key<K, F>(&self, key_function: F) -> Self
            where
                F: FnMut(&T) -> K,
                K: Ord;

            #[expr(Self::from($))]
            /// Returns a copy sorted by cached keys produced by `key_function`.
            pub fn sort_by_cached_key<K, F>(&self, key_function: F) -> Self
            where
                F: FnMut(&T) -> K,
                K: Ord;

            #[expr(Self::from($))]
            /// Returns an unstable-sorted copy by cached keys produced by `f`.
            pub fn sort_unstable_by_cached_key<K, F>(&self, f: F) -> Self
            where
                F: FnMut(&T) -> K,
                K: Ord;
        }
    }

    delegate! {
        to self.inner {
            #[expr((Self::from($.0), $.1))]
            /// Returns the vector without its last element and the removed value.
            ///
            /// Returns a clone of the empty vector and `None` when the vector is empty.
            pub fn pop(&self) -> (Self, Option<Arc<T>>);
        }
    }
}

impl<T: Sized> PersistentVector<T> {
    delegate! {
        to self.inner {
            #[expr($.map(Self::from))]
            /// Returns a vector with `value` inserted at `index`.
            ///
            /// Rebuilds the vector in O(n) time.
            ///
            /// # Errors
            /// Returns an error if `index` is greater than the vector length.
            pub fn insert(&self, index: usize, value: T) -> Result<Self, PersistentVectorError>;

            #[expr(Self::from($))]
            /// Returns a vector with all elements from `iter` appended.
            pub fn extend<I>(&self, iter: I) -> Self
            where
                I: IntoIterator<Item = T>;
        }
    }

    delegate! {
        to self.inner {
            #[expr($.map(Self::from))]
            /// Returns a vector with the element at `index` replaced.
            ///
            /// # Errors
            /// Returns an error if `index` is outside the vector.
            pub fn set(&self, index: usize, value: T) -> Result<Self, PersistentVectorError>;

            #[expr($.map(Self::from))]
            /// Returns a vector with the element at `index` updated by `f`.
            ///
            /// # Errors
            /// Returns an error if `index` is outside the vector.
            pub fn update<F>(&self, index: usize, f: F) -> Result<Self, PersistentVectorError>
            where
                F: FnOnce(&T) -> T;
        }
    }
}

impl<T: ?Sized> From<PersistentVectorInner<T, NODE_CAPACITY>> for PersistentVector<T> {
    fn from(inner: PersistentVectorInner<T, NODE_CAPACITY>) -> Self {
        Self { inner }
    }
}

impl<T: ?Sized> Default for PersistentVector<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: ?Sized> Clone for PersistentVector<T> {
    fn clone(&self) -> Self {
        Self {
            inner: self.inner.clone(),
        }
    }
}

impl<T: ?Sized> IntoIterator for &PersistentVector<T> {
    type Item = Arc<T>;
    type IntoIter = Iter<T, NODE_CAPACITY>;

    fn into_iter(self) -> Self::IntoIter {
        (&self.inner).into_iter()
    }
}

impl<T: ?Sized> IntoIterator for PersistentVector<T> {
    type Item = Arc<T>;
    type IntoIter = Iter<T, NODE_CAPACITY>;

    fn into_iter(self) -> Self::IntoIter {
        self.inner.into_iter()
    }
}

impl<T> FromIterator<T> for PersistentVector<T> {
    fn from_iter<I: IntoIterator<Item = T>>(iter: I) -> Self {
        Self {
            inner: iter.into_iter().collect(),
        }
    }
}

impl<T: PartialEq + ?Sized> PartialEq for PersistentVector<T> {
    fn eq(&self, other: &Self) -> bool {
        self.inner == other.inner
    }
}

impl<T: Eq + ?Sized> Eq for PersistentVector<T> {}

impl<T: Debug + ?Sized> Debug for PersistentVector<T> {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        Debug::fmt(&self.inner, f)
    }
}

/// Immutable, structurally shared radix-tree vector parameterized by node `CAPACITY`.
///
/// # Invariants
/// - `size == 0` if and only if `root.is_none()`.
/// - `height == 0` if and only if `root.is_none()` or `root` is a leaf node.
/// - If `root` is a branch node, `height == root.level()`.
/// - Every reachable node satisfies `Node` invariants, and all leaf nodes
///   sit at the same depth (`height`) from the root.
///
/// # Exclusions
/// - Does not implement `Serialize` / `Deserialize` directly.
struct PersistentVectorInner<T: ?Sized, const CAPACITY: usize> {
    root: Option<Arc<Node<T, CAPACITY>>>,
    size: usize,
    height: usize,
}

/// Invariants:
///
/// - `COUNT >= 2`.
/// - `level == 0` if and only if this is a leaf node.
/// - `level > 0` if and only if this is a branch node.
/// - Every child of a branch node has `level == self.level - 1`.
/// - Branch nodes always contain at least one child.
/// - Leaf nodes always contain at least one value.
/// - Empty nodes are never represented.
///
/// - Elements are stored in index order without gaps.
///
/// - Branch nodes:
///   - `children.length() > 0`.
///   - Every child exists within `children.length()`.
///   - Every child satisfies the level invariant.
///   - Children after `children.length()` are uninitialized.
///
/// - Leaf nodes:
///   - `values.length() > 0`.
///   - All values within `values.length()` are initialized.
///   - Values are stored contiguously.
///
/// Valid:
/// - Branch node with children `[A, B, C]`.
/// - Leaf node with values `[a, b, c]`.
///
/// Invalid:
/// - Branch node with zero children.
/// - Leaf node with zero values.
/// - Child with an incorrect level.
/// - Any internal gap.
///
/// - Non-empty nodes only.
/// - Level ordering is preserved.
/// - Children are stored in index order.
/// - All children except the last child are full.
/// - Only the last child may be partially filled.
enum Node<T: ?Sized, const COUNT: usize> {
    Branch(BranchNode<T, COUNT>),
    Leaf(LeafNode<T, COUNT>),
}

impl<T: ?Sized, const CAPACITY: usize> PersistentVectorInner<T, CAPACITY> {
    #[inline]
    pub const fn new() -> Self {
        Self {
            root: None,
            size: 0,
            height: 0,
        }
    }

    #[inline]
    pub const fn len(&self) -> usize {
        self.size
    }

    #[inline]
    pub const fn height(&self) -> usize {
        self.height
    }

    #[inline]
    pub fn capacity(&self) -> usize {
        if self.root.is_none() {
            0
        } else {
            CAPACITY.pow(
                u32::try_from(self.height + 1).expect("persistent vector height must fit in u32"),
            )
        }
    }

    #[inline]
    pub const fn is_empty(&self) -> bool {
        self.size == 0
    }

    #[inline]
    pub fn first(&self) -> Option<Arc<T>> {
        self.get(0)
    }

    #[inline]
    pub fn last(&self) -> Option<Arc<T>> {
        if self.is_empty() {
            return None;
        }

        self.get(self.size - 1)
    }

    pub fn get(&self, index: usize) -> Option<Arc<T>> {
        if index >= self.size {
            return None;
        }

        self.root.as_ref()?.get(index)
    }

    fn from_arc_iter<I>(iter: I) -> Self
    where
        I: IntoIterator<Item = Arc<T>>,
    {
        let mut leaves = Vec::new();
        let mut values = NodeArray::new();
        let mut size = 0usize;

        for value in iter {
            let inserted = values.push(value);
            assert!(inserted, "leaf node capacity exceeded");
            size = size
                .checked_add(1)
                .expect("persistent vector length overflow");

            if values.length() == CAPACITY {
                // SAFETY: A full leaf contains exactly CAPACITY initialized values.
                let leaf = unsafe { LeafNode::new_unchecked(values) };
                // SAFETY: The newly-created leaf satisfies the node invariants.
                leaves.push(Arc::new(unsafe { Node::new_unchecked(Node::Leaf(leaf)) }));
                values = NodeArray::new();
            }
        }

        if values.length() > 0 {
            // SAFETY: All values were inserted through the checked NodeArray API.
            let leaf = unsafe { LeafNode::new_unchecked(values) };
            // SAFETY: The nonempty leaf satisfies the node invariants.
            leaves.push(Arc::new(unsafe { Node::new_unchecked(Node::Leaf(leaf)) }));
        }

        if leaves.is_empty() {
            return Self::new();
        }

        let mut level = 0usize;
        while leaves.len() > 1 {
            let mut parents = Vec::with_capacity(leaves.len().div_ceil(CAPACITY));
            for children_slice in leaves.chunks(CAPACITY) {
                let mut children = NodeArray::new();
                for child in children_slice {
                    let inserted = children.push(child.clone());
                    assert!(inserted, "branch node capacity exceeded");
                }

                // SAFETY: Children are nonempty and all have the same level.
                let branch = unsafe { BranchNode::new_unchecked(children, level + 1) };
                // SAFETY: The branch satisfies the node invariants.
                parents.push(Arc::new(unsafe {
                    Node::new_unchecked(Node::Branch(branch))
                }));
            }
            leaves = parents;
            level += 1;
        }

        let Some(root) = leaves.pop() else {
            unreachable!("nonempty bulk build must produce a root");
        };

        Self {
            root: Some(root),
            size,
            height: level,
        }
    }

    pub fn pop(&self) -> (Self, Option<Arc<T>>) {
        if self.size == 0 {
            return (self.clone(), None);
        }

        let Some(root) = self.root.as_ref() else {
            unreachable!("nonempty vector must have a root");
        };

        let mut result = Self::new();

        match root.pop() {
            PopResult::Empty(value) => (result, Some(value)),

            PopResult::Update { node: root, value } => {
                result.root = Some(root);
                result.size = self.size - 1;
                result.height = result.root.as_ref().map_or(0, |node| node.level());

                (result, Some(value))
            }
        }
    }

    pub fn truncate(&self, length: usize) -> Result<Self, PersistentVectorError> {
        if length > self.size {
            return Err(PersistentVectorError::LengthOutOfBounds {
                length,
                len: self.size,
            });
        }

        if length == 0 {
            return Ok(Self::new());
        }

        if length == self.size {
            return Ok(self.clone());
        }

        let Some(root) = self.root.as_ref() else {
            unreachable!("nonempty vector must have a root");
        };

        match root.truncate(length) {
            TruncateResult::Empty => Ok(Self::new()),

            TruncateResult::Node(root) => Ok(Self {
                height: root.level(),
                root: Some(root),
                size: length,
            }),
        }
    }

    pub fn clear(&self) -> Self {
        Self::new()
    }

    pub fn push(&self, value: Arc<T>) -> Self {
        let mut result = self.clone();

        match result.root.take() {
            None => {
                let mut values = NodeArray::new();

                // SAFETY: An empty node array has one free slot.
                unsafe {
                    values.push_unchecked(value);
                }

                // SAFETY: The preceding push created a leaf with one initialized value.
                let leaf = unsafe { LeafNode::new_unchecked(values) };

                // SAFETY: The leaf node satisfies the node invariants.
                let root = unsafe { Node::new_unchecked(Node::Leaf(leaf)) };
                result.root = Some(Arc::new(root));

                result.height = 0;
                result.size = 1;

                result
            }

            Some(root) => {
                match root.try_push(value.clone()) {
                    PushResult::Update(node) => {
                        result.root = Some(node);
                    }

                    PushResult::Full => {
                        let new_child = Node::singleton(result.height, value);

                        let mut children = NodeArray::new();

                        // SAFETY: The array is empty, then has one slot; capacity is >= 2.
                        unsafe {
                            children.push_unchecked(root);
                            children.push_unchecked(new_child);
                        }

                        // SAFETY: The old root and new child have matching levels and are
                        // contiguous initialized children of the new branch.
                        let branch =
                            unsafe { BranchNode::new_unchecked(children, result.height + 1) };

                        // SAFETY: The branch node satisfies the node invariants.
                        let root = unsafe { Node::new_unchecked(Node::Branch(branch)) };
                        result.root = Some(Arc::new(root));

                        result.height += 1;
                    }
                }

                result.size += 1;
                result
            }
        }
    }

    pub fn append(&self, other: &Self) -> Self {
        let mut result = self.clone();

        for value in other {
            result = result.push(value);
        }

        result
    }

    pub fn remove(&self, index: usize) -> Result<Self, PersistentVectorError> {
        if index >= self.size {
            return Err(PersistentVectorError::IndexOutOfBounds {
                index,
                len: self.size,
            });
        }

        let mut values = Vec::with_capacity(self.size - 1);

        for (item_index, value) in self.iter().enumerate() {
            if item_index != index {
                values.push(value);
            }
        }

        Ok(Self::from_arc_iter(values))
    }

    pub fn iter(&self) -> Iter<T, CAPACITY> {
        Iter::new(self.root.clone(), self.size)
    }

    #[inline]
    pub fn contains(&self, value: &T) -> bool
    where
        T: PartialEq,
    {
        self.iter().any(|item| item.as_ref() == value)
    }

    pub fn sort(&self) -> Self
    where
        T: Ord,
    {
        let mut values: Vec<Arc<T>> = self.iter().collect();

        values.sort_by(|left, right| left.as_ref().cmp(right.as_ref()));

        Self::from_arc_iter(values)
    }

    pub fn sort_unstable(&self) -> Self
    where
        T: Ord,
    {
        let mut values: Vec<Arc<T>> = self.iter().collect();

        values.sort_unstable_by(|left, right| left.as_ref().cmp(right.as_ref()));

        Self::from_arc_iter(values)
    }

    pub fn sort_by<F>(&self, mut compare: F) -> Self
    where
        F: FnMut(&T, &T) -> std::cmp::Ordering,
    {
        let mut values: Vec<Arc<T>> = self.iter().collect();

        values.sort_by(|a, b| compare(a.as_ref(), b.as_ref()));

        Self::from_arc_iter(values)
    }

    pub fn sort_unstable_by<F>(&self, mut compare: F) -> Self
    where
        F: FnMut(&T, &T) -> std::cmp::Ordering,
    {
        let mut values: Vec<Arc<T>> = self.iter().collect();

        values.sort_unstable_by(|a, b| compare(a.as_ref(), b.as_ref()));

        Self::from_arc_iter(values)
    }

    pub fn sort_by_key<K, F>(&self, mut key_function: F) -> Self
    where
        F: FnMut(&T) -> K,
        K: Ord,
    {
        let mut values: Vec<Arc<T>> = self.iter().collect();

        values.sort_by_key(|value| key_function(value.as_ref()));

        Self::from_arc_iter(values)
    }

    pub fn sort_unstable_by_key<K, F>(&self, mut key_function: F) -> Self
    where
        F: FnMut(&T) -> K,
        K: Ord,
    {
        let mut values: Vec<Arc<T>> = self.iter().collect();

        values.sort_unstable_by_key(|value| key_function(value.as_ref()));

        Self::from_arc_iter(values)
    }

    pub fn sort_by_cached_key<K, F>(&self, mut key_function: F) -> Self
    where
        F: FnMut(&T) -> K,
        K: Ord,
    {
        let mut values: Vec<(K, Arc<T>)> = self
            .iter()
            .map(|value| (key_function(value.as_ref()), value))
            .collect();

        values.sort_by(|left, right| left.0.cmp(&right.0));

        Self::from_arc_iter(values.into_iter().map(|(_, value)| value))
    }

    pub fn sort_unstable_by_cached_key<K, F>(&self, mut f: F) -> Self
    where
        F: FnMut(&T) -> K,
        K: Ord,
    {
        let mut values: Vec<(K, Arc<T>)> = self
            .iter()
            .map(|value| (f(value.as_ref()), value))
            .collect();

        values.sort_unstable_by(|left, right| left.0.cmp(&right.0));

        Self::from_arc_iter(values.into_iter().map(|(_, value)| value))
    }
}

impl<T: Sized, const CAPACITY: usize> PersistentVectorInner<T, CAPACITY> {
    pub fn set(&self, index: usize, value: T) -> Result<Self, PersistentVectorError> {
        if index >= self.size {
            return Err(PersistentVectorError::IndexOutOfBounds {
                index,
                len: self.size,
            });
        }

        let Some(root) = self.root.as_ref() else {
            unreachable!("nonempty vector must have a root");
        };
        let Some(new_root) = root.set(index, Arc::new(value)) else {
            unreachable!("validated vector index must resolve to a node");
        };

        Ok(Self {
            root: Some(new_root),
            size: self.size,
            height: self.height,
        })
    }

    pub fn update<F>(&self, index: usize, f: F) -> Result<Self, PersistentVectorError>
    where
        F: FnOnce(&T) -> T,
    {
        let old = self
            .get(index)
            .ok_or(PersistentVectorError::IndexOutOfBounds {
                index,
                len: self.size,
            })?;

        let new_value = Arc::new(f(&old));

        let Some(root) = self.root.as_ref() else {
            unreachable!("nonempty vector must have a root");
        };
        let Some(root) = root.set(index, new_value) else {
            unreachable!("validated vector index must resolve to a node");
        };

        Ok(Self {
            root: Some(root),
            size: self.size,
            height: self.height,
        })
    }

    pub fn insert(&self, index: usize, value: T) -> Result<Self, PersistentVectorError> {
        if index > self.size {
            return Err(PersistentVectorError::IndexOutOfBounds {
                index,
                len: self.size,
            });
        }

        let value = Arc::new(value);
        let mut values = Vec::with_capacity(self.size + 1);

        for (item_index, current) in self.iter().enumerate() {
            if item_index == index {
                values.push(value.clone());
            }

            values.push(current);
        }

        if index == self.size {
            values.push(value);
        }

        Ok(Self::from_arc_iter(values))
    }

    pub fn extend<I>(&self, iter: I) -> Self
    where
        I: IntoIterator<Item = T>,
    {
        let mut result = self.clone();

        for value in iter {
            result = result.push(Arc::new(value));
        }

        result
    }
}

impl<T: ?Sized, const COUNT: usize> Node<T, COUNT> {
    fn new(kind: Self) -> Result<Self, String> {
        Self::validate(&kind)?;

        Ok(Self::new_raw(kind))
    }

    /// Creates a node without validating invariants.
    ///
    /// # Safety
    ///
    /// The caller must guarantee that:
    /// - `0 < length <= COUNT`.
    /// - `level == 0` if and only if `kind` is `Leaf`.
    /// - `level > 0` if and only if `kind` is `Branch`.
    /// - Branch children all have `level == level - 1`.
    /// - Leaf and branch arrays satisfy the `Some...Some,None...None` layout.
    const unsafe fn new_unchecked(kind: Self) -> Self {
        Self::new_raw(kind)
    }

    #[inline]
    const fn new_raw(kind: Self) -> Self {
        kind
    }

    fn validate(&self) -> Result<(), String> {
        match self {
            Self::Leaf(leaf) => leaf.validate(),

            Self::Branch(branch) => branch.validate(),
        }
    }

    fn validate_node(&self) -> Result<(), String> {
        Self::validate(self)
    }

    fn singleton(level: usize, value: Arc<T>) -> Arc<Self> {
        if level == 0 {
            let mut leaf = NodeArray::new();
            leaf.push(value);
            // SAFETY: `leaf` contains one initialized value.
            let leaf = unsafe { LeafNode::new_unchecked(leaf) };
            // SAFETY: The leaf satisfies the node invariants.
            return Arc::new(unsafe { Self::new_unchecked(Self::Leaf(leaf)) });
        }

        let mut node_array = NodeArray::new();
        node_array.push(Self::singleton(level - 1, value));
        // SAFETY: The recursively constructed child has level `level - 1`.
        let branch = unsafe { BranchNode::new_unchecked(node_array, level) };

        // SAFETY: The branch node satisfies the node invariants.
        Arc::new(unsafe { Self::new_unchecked(Self::Branch(branch)) })
    }

    #[inline]
    const fn length(&self) -> usize {
        match self {
            Self::Branch(branch) => branch.children.length,
            Self::Leaf(leaf) => leaf.values.length,
        }
    }

    #[inline]
    const fn length_mut(&mut self) -> &mut usize {
        match self {
            Self::Branch(branch) => &mut branch.children.length,
            Self::Leaf(leaf) => &mut leaf.values.length,
        }
    }

    #[inline]
    const fn level(&self) -> usize {
        match &self {
            Self::Branch(branch) => branch.level,
            Self::Leaf(_) => 0,
        }
    }

    #[inline]
    fn span(&self) -> usize {
        match self {
            Self::Branch(branch) => branch.span(),
            Self::Leaf(leaf) => leaf.span(),
        }
    }

    #[inline]
    fn child_span(&self) -> usize {
        match self {
            Self::Branch(branch) => branch.child_span(),
            Self::Leaf(_) => 1,
        }
    }

    #[inline]
    fn maximum_capacity(&self) -> usize {
        COUNT.pow(u32::try_from(self.level() + 1).expect("node level must fit in u32"))
    }

    const fn is_leaf(&self) -> bool {
        matches!(self, Self::Leaf(_))
    }

    const fn is_branch(&self) -> bool {
        !self.is_leaf()
    }

    #[inline]
    fn leaf(&self) -> &LeafNode<T, COUNT> {
        let Self::Leaf(items) = self else {
            unreachable!("Node invariant violated");
        };
        items
    }

    #[inline]
    fn leaf_mut(&mut self) -> &mut LeafNode<T, COUNT> {
        let Self::Leaf(items) = self else {
            unreachable!("Node invariant violated");
        };
        items
    }

    #[inline]
    fn branch(&self) -> &BranchNode<T, COUNT> {
        let Self::Branch(children) = self else {
            unreachable!("Node invariant violated");
        };
        children
    }

    #[inline]
    fn branch_mut(&mut self) -> &mut BranchNode<T, COUNT> {
        let Self::Branch(children) = self else {
            unreachable!("Node invariant violated");
        };
        children
    }

    /// Returns a shared reference to the inner leaf items without checking the node type.
    ///
    /// # Safety
    ///
    /// The caller must guarantee that `self` is [`Self::Leaf`].
    ///
    /// Calling this method on a branch node violates memory safety and results in
    /// Undefined Behavior, as it misinterprets branch node memory layout as leaf items.
    #[inline]
    const unsafe fn leaf_unchecked(&self) -> &LeafNode<T, COUNT> {
        match self {
            Self::Leaf(items) => items,
            // SAFETY: This method's safety contract requires `self` to be a leaf.
            Self::Branch(_) => unsafe { std::hint::unreachable_unchecked() },
        }
    }

    /// Returns a mutable reference to the inner leaf items without checking the node type.
    ///
    /// # Safety
    ///
    /// The caller must guarantee that `self` is [`Self::Leaf`].
    ///
    /// Calling this method on a branch node violates memory safety and results in
    /// Undefined Behavior, as it misinterprets branch node memory layout as leaf items.
    #[inline]
    const unsafe fn leaf_mut_unchecked(&mut self) -> &mut LeafNode<T, COUNT> {
        match self {
            Self::Leaf(items) => items,
            // SAFETY: This method's safety contract requires `self` to be a leaf.
            Self::Branch(_) => unsafe { std::hint::unreachable_unchecked() },
        }
    }

    /// Returns a shared reference to the inner branch children without checking the node type.
    ///
    /// # Safety
    ///
    /// The caller must guarantee that `self` is [`Self::Branch`].
    ///
    /// Calling this method on a leaf node violates memory safety and results in
    /// Undefined Behavior, as it misinterprets leaf node memory layout as branch children.
    #[inline]
    const unsafe fn branch_unchecked(&self) -> &BranchNode<T, COUNT> {
        match self {
            Self::Branch(items) => items,
            // SAFETY: This method's safety contract requires `self` to be a branch.
            Self::Leaf(_) => unsafe { std::hint::unreachable_unchecked() },
        }
    }

    /// Returns a mutable reference to the inner branch children without checking the node type.
    ///
    /// # Safety
    ///
    /// The caller must guarantee that `self` is [`Self::Branch`].
    ///
    /// Calling this method on a leaf node violates memory safety and results in
    /// Undefined Behavior, as it misinterprets leaf node memory layout as branch children.
    #[inline]
    const unsafe fn branch_mut_unchecked(&mut self) -> &mut BranchNode<T, COUNT> {
        match self {
            Self::Branch(items) => items,
            // SAFETY: This method's safety contract requires `self` to be a branch.
            Self::Leaf(_) => unsafe { std::hint::unreachable_unchecked() },
        }
    }

    #[inline]
    const fn try_leaf(&self) -> Option<&LeafNode<T, COUNT>> {
        let Self::Leaf(items) = self else {
            return None;
        };
        Some(items)
    }

    #[inline]
    const fn try_branch(&self) -> Option<&BranchNode<T, COUNT>> {
        let Self::Branch(children) = self else {
            return None;
        };
        Some(children)
    }

    fn replace_child(&self, index: usize, child: Arc<Self>) -> Arc<Self> {
        debug_assert!(index < self.length());
        debug_assert!(self.is_branch());
        debug_assert!(self.level() > 0);
        debug_assert_eq!(self.level() - 1, child.level());

        let mut node = self.clone();

        if node.branch_mut().children.replace(index, child).is_none() {
            unreachable!("validated child index must be initialized");
        }

        Arc::new(node)
    }

    fn append_child(&self, child: Arc<Self>) -> AppendChildResult<T, COUNT> {
        if self.length() == COUNT {
            return AppendChildResult::Full;
        }
        debug_assert!(self.is_branch());
        debug_assert!(self.level() > 0);
        debug_assert_eq!(self.level() - 1, child.level());

        let mut node = self.clone();
        if !node.branch_mut().children.push(child) {
            unreachable!("non-full branch must have room for another child");
        }
        AppendChildResult::AppendNode(Arc::new(node))
    }

    fn get(&self, index: usize) -> Option<Arc<T>> {
        match self {
            Self::Leaf(leaf) => leaf.get(index).cloned(),
            Self::Branch(_) => {
                let child_span = self.child_span();

                let child = index / child_span;
                let rest = index % child_span;

                self.branch().get(child)?.get(rest)
            }
        }
    }

    fn set(&self, index: usize, value: Arc<T>) -> Option<Arc<Self>> {
        match self {
            Self::Leaf(_leaf) => {
                let mut node = self.clone();

                node.leaf_mut().values.replace(index, value)?;

                Some(Arc::new(node))
            }

            Self::Branch(branch) => {
                let child = index / self.child_span();
                let rest = index % self.child_span();

                let target = branch.children.get(child)?;

                let new_child = target.set(rest, value)?;

                let mut node = self.clone();

                let branch = node.branch_mut();

                // `child` is already validated to be within `branch.children.length()`.
                branch.children.replace(child, new_child);

                Some(Arc::new(node))
            }
        }
    }

    fn try_push(&self, value: Arc<T>) -> PushResult<T, COUNT> {
        match self {
            Self::Leaf(_leaf) => {
                if self.length() == COUNT {
                    PushResult::Full
                } else {
                    // Leaf has spare capacity; append at `length` in a cloned node.
                    let mut node = self.clone();
                    node.leaf_mut().values.push(value);
                    PushResult::Update(Arc::new(node))
                }
            }
            Self::Branch(_children) => {
                let last_child_index = self.length() - 1;
                let Some(last_child) = self.branch().children.get(last_child_index).cloned() else {
                    unreachable!("nonempty branch must contain its last child");
                };
                let result = last_child.try_push(value.clone());

                match result {
                    PushResult::Update(updated_child) => {
                        // Path-copy the parent to point to the updated child node.
                        let replaced = self.replace_child(last_child_index, updated_child);
                        PushResult::Update(replaced)
                    }
                    PushResult::Full => {
                        if self.length() == COUNT {
                            // Parent branch is also full; signal caller to grow height.
                            PushResult::Full
                        } else {
                            // Allocate a singleton branch chain matching child level `self.level() - 1`.
                            let new_child = Self::singleton(self.level() - 1, value);
                            match self.append_child(new_child) {
                                AppendChildResult::AppendNode(node) => PushResult::Update(node),
                                AppendChildResult::Full => {
                                    unreachable!("non-full branch must accept a child")
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    fn pop(&self) -> PopResult<T, COUNT> {
        match self {
            Self::Leaf(leaf) => {
                if leaf.values.length() == 1 {
                    let Some(value) = leaf.values.last().cloned() else {
                        unreachable!("leaf node must contain its last value");
                    };
                    return PopResult::Empty(value);
                }

                let mut node = self.clone();

                let Some(pop_value) = node.leaf_mut().values.pop() else {
                    unreachable!("leaf node must contain a value to pop");
                };

                PopResult::Update {
                    node: Arc::new(node),
                    value: pop_value,
                }
            }

            Self::Branch(branch) => {
                let last = branch.children.length() - 1;

                let Some(child) = branch.children.get(last) else {
                    unreachable!("branch node must contain its last child");
                };

                match child.pop() {
                    PopResult::Update {
                        node: new_child,
                        value: new_value,
                    } => {
                        let mut node = self.clone();

                        node.branch_mut().children.replace(last, new_child);

                        PopResult::Update {
                            node: Arc::new(node),
                            value: new_value,
                        }
                    }

                    PopResult::Empty(value) => {
                        let mut node = self.clone();

                        node.branch_mut().children.pop();

                        if node.branch().children.length() == 0 {
                            PopResult::Empty(value)
                        } else {
                            PopResult::Update {
                                node: Arc::new(node),
                                value,
                            }
                        }
                    }
                }
            }
        }
    }

    fn truncate(&self, length: usize) -> TruncateResult<T, COUNT> {
        match self {
            Self::Leaf(_leaf) => {
                if length == 0 {
                    return TruncateResult::Empty;
                }

                let mut node = self.clone();

                node.leaf_mut().values.truncate(length);

                TruncateResult::Node(Arc::new(node))
            }

            Self::Branch(branch) => {
                let span = self.child_span();

                let child_index = length / span;
                let child_length = length % span;

                let mut node = self.clone();

                if child_length == 0 {
                    node.branch_mut().children.truncate(child_index);
                } else {
                    // SAFETY: For a nonzero remainder, `child_index` is the child
                    // containing the requested prefix and is within the initialized children.
                    let child = unsafe { branch.children.get_unchecked(child_index) };

                    match child.truncate(child_length) {
                        TruncateResult::Empty => {
                            node.branch_mut().children.truncate(child_index);
                        }

                        TruncateResult::Node(new_child) => {
                            node.branch_mut().children.replace(child_index, new_child);

                            node.branch_mut().children.truncate(child_index + 1);
                        }
                    }
                }

                if node.branch().children.length() == 0 {
                    TruncateResult::Empty
                } else {
                    TruncateResult::Node(Arc::new(node))
                }
            }
        }
    }
}

impl<T: ?Sized, const CAPACITY: usize> Default for PersistentVectorInner<T, CAPACITY> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: ?Sized, const CAPACITY: usize> IntoIterator for &PersistentVectorInner<T, CAPACITY> {
    type Item = Arc<T>;
    type IntoIter = Iter<T, CAPACITY>;

    fn into_iter(self) -> Self::IntoIter {
        Iter::new(self.root.clone(), self.size)
    }
}

impl<T: ?Sized, const CAPACITY: usize> IntoIterator for PersistentVectorInner<T, CAPACITY> {
    type Item = Arc<T>;
    type IntoIter = Iter<T, CAPACITY>;

    fn into_iter(self) -> Self::IntoIter {
        Iter::new(self.root, self.size)
    }
}

impl<T, const CAPACITY: usize> FromIterator<T> for PersistentVectorInner<T, CAPACITY> {
    fn from_iter<I: IntoIterator<Item = T>>(iter: I) -> Self {
        Self::from_arc_iter(iter.into_iter().map(Arc::new))
    }
}

impl<T: PartialEq + ?Sized, const CAPACITY: usize> PartialEq
    for PersistentVectorInner<T, CAPACITY>
{
    fn eq(&self, other: &Self) -> bool {
        if self.size != other.size {
            return false;
        }

        if match (&self.root, &other.root) {
            (None, None) => true,
            (Some(left), Some(right)) => Arc::ptr_eq(left, right),
            _ => false,
        } {
            return true;
        }

        self.iter().zip(other.iter()).all(|(a, b)| a == b)
    }
}

impl<T: Eq + ?Sized, const CAPACITY: usize> Eq for PersistentVectorInner<T, CAPACITY> {}

impl<T: Debug + ?Sized, const CAPACITY: usize> Debug for PersistentVectorInner<T, CAPACITY> {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        let mut debug_list = f.debug_list();

        for value in self {
            debug_list.entry(&value);
        }

        debug_list.finish()
    }
}

impl<T: ?Sized, const CAPACITY: usize> Clone for PersistentVectorInner<T, CAPACITY> {
    fn clone(&self) -> Self {
        Self {
            root: self.root.clone(),
            size: self.size,
            height: self.height,
        }
    }
}

impl<T: ?Sized, const COUNT: usize> Clone for Node<T, COUNT> {
    fn clone(&self) -> Self {
        match self {
            Self::Branch(branch) => Self::Branch(branch.clone()),
            Self::Leaf(leaf) => Self::Leaf(leaf.clone()),
        }
    }
}

enum TruncateResult<T: ?Sized, const COUNT: usize> {
    Node(Arc<Node<T, COUNT>>),
    Empty,
}

enum PopResult<T: ?Sized, const COUNT: usize> {
    Update {
        node: Arc<Node<T, COUNT>>,
        value: Arc<T>,
    },
    Empty(Arc<T>),
}

enum PushResult<T: ?Sized, const COUNT: usize> {
    Update(Arc<Node<T, COUNT>>),
    Full,
}

impl<T: ?Sized, const COUNT: usize> PushResult<T, COUNT> {
    const fn is_full(&self) -> bool {
        matches!(self, Self::Full)
    }

    const fn is_update(&self) -> bool {
        !self.is_full()
    }
}

enum AppendChildResult<T: ?Sized, const COUNT: usize> {
    Full,
    AppendNode(Arc<Node<T, COUNT>>),
}

#[cfg(test)]
mod test;
