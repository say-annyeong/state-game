#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::super::PersistentVector;

    /// Verifies initial empty state invariants.
    #[test]
    fn test_new_and_empty() {
        let vector: PersistentVector<i32> = PersistentVector::new();
        assert_eq!(vector.len(), 0);
        assert!(vector.is_empty());
        assert_eq!(vector.height(), 0);
        assert_eq!(vector.first(), None);
        assert_eq!(vector.last(), None);
        assert_eq!(vector.get(0), None);
    }

    /// Verifies structural sharing and immutability of prior versions across pushes.
    #[test]
    fn test_push_and_persistence() {
        let initial_vector: PersistentVector<i32> = PersistentVector::new();
        let first_vector = initial_vector.push(Arc::new(10));
        let second_vector = first_vector.push(Arc::new(20));
        let third_vector = second_vector.push(Arc::new(30));

        assert_eq!(initial_vector.len(), 0);
        assert_eq!(first_vector.len(), 1);
        assert_eq!(second_vector.len(), 2);
        assert_eq!(third_vector.len(), 3);

        assert_eq!(*first_vector.get(0).unwrap(), 10);

        assert_eq!(*second_vector.get(0).unwrap(), 10);
        assert_eq!(*second_vector.get(1).unwrap(), 20);

        assert_eq!(*third_vector.get(0).unwrap(), 10);
        assert_eq!(*third_vector.get(1).unwrap(), 20);
        assert_eq!(*third_vector.get(2).unwrap(), 30);

        assert_eq!(*third_vector.first().unwrap(), 10);
        assert_eq!(*third_vector.last().unwrap(), 30);
    }

    /// Verifies tree height expansion when pushing beyond leaf capacity.
    #[test]
    fn test_large_push_and_tree_expansion() {
        let mut vector = PersistentVector::new();
        let count = 200;

        for i in 0..count {
            vector = vector.push(Arc::new(i));
            assert_eq!(vector.len(), i + 1);
            assert_eq!(*vector.get(i).unwrap(), i);
        }

        assert_eq!(vector.len(), count);
        assert!(vector.height() > 0);

        for i in 0..count {
            assert_eq!(*vector.get(i).unwrap(), i);
        }
    }

    /// Verifies `set` and `update` immutability and out-of-bounds error handling.
    #[test]
    fn test_set_and_update() {
        let mut vector = PersistentVector::new();
        for i in 0..20 {
            vector = vector.push(Arc::new(i * 10));
        }

        let vector_set = vector.set(5, 999).unwrap();
        assert_eq!(*vector.get(5).unwrap(), 50);
        assert_eq!(*vector_set.get(5).unwrap(), 999);
        assert_eq!(vector_set.len(), 20);

        assert!(vector.set(100, 500).is_err());

        let vector_updated = vector.update(5, |value| value + 1).unwrap();
        assert_eq!(*vector_updated.get(5).unwrap(), 51);
        assert!(vector.update(100, |value| value + 1).is_err());
    }

    /// Verifies `pop` shrinking down to empty and returning `None` when empty.
    #[test]
    fn test_pop() {
        let mut vector = PersistentVector::new();
        for i in 0..15 {
            vector = vector.push(Arc::new(i));
        }

        let mut current = vector;
        for i in (0..15).rev() {
            assert_eq!(current.len(), i + 1);
            assert_eq!(*current.last().unwrap(), i);
            current = current.pop().unwrap();
        }

        assert_eq!(current.len(), 0);
        assert!(current.is_empty());
        assert!(current.pop().is_none());
    }

    /// Verifies `truncate` and `clear` preserve the original version.
    #[test]
    fn test_truncate_and_clear() {
        let mut vector = PersistentVector::new();
        for i in 0..30 {
            vector = vector.push(Arc::new(i));
        }

        let truncated = vector.truncate(10);
        assert_eq!(truncated.len(), 10);
        assert_eq!(vector.len(), 30);

        for i in 0..10 {
            assert_eq!(*truncated.get(i).unwrap(), i);
        }

        let cleared = vector.clear();
        assert_eq!(cleared.len(), 0);
        assert!(cleared.is_empty());
    }

    /// Verifies `append`, `insert`, and `remove`.
    #[test]
    fn test_structure_modifications() {
        let mut vec1 = PersistentVector::new();
        for i in 0..5 {
            vec1 = vec1.push(Arc::new(i));
        }

        let mut vec2 = PersistentVector::new();
        for i in 5..10 {
            vec2 = vec2.push(Arc::new(i));
        }

        let appended = vec1.append(&vec2);
        assert_eq!(appended.len(), 10);
        for i in 0..10 {
            assert_eq!(*appended.get(i).unwrap(), i);
        }

        let inserted = vec1.insert(2, 99);
        assert_eq!(inserted.len(), 6);
        assert_eq!(*inserted.get(2).unwrap(), 99);
        assert_eq!(*inserted.get(3).unwrap(), 2);

        let removed = inserted.remove(2);
        assert_eq!(removed.len(), 5);
        assert_eq!(*removed.get(2).unwrap(), 2);
    }

    /// Verifies forward, reverse (`DoubleEndedIterator`), and `ExactSizeIterator` behavior.
    #[test]
    fn test_iterators() {
        let mut vector = PersistentVector::new();
        for i in 0..25 {
            vector = vector.push(Arc::new(i));
        }

        let forward: Vec<i32> = vector.iter().map(|value| *value).collect();
        let expected: Vec<i32> = (0..25).collect();
        assert_eq!(forward, expected);

        let backward: Vec<i32> = vector.iter().rev().map(|value| *value).collect();
        let expected_rev: Vec<i32> = (0..25).rev().collect();
        assert_eq!(backward, expected_rev);

        let into_iter_values: Vec<i32> = (&vector).into_iter().map(|value| *value).collect();
        assert_eq!(into_iter_values, expected);

        let mut iter = vector.iter();
        assert_eq!(iter.len(), 25);
        iter.next();
        assert_eq!(iter.len(), 24);
    }

    /// Verifies all sorting variants (`sort`, `sort_unstable`, `sort_by`, `sort_by_key`, `sort_by_cached_key`).
    #[test]
    fn test_sorting_functions() {
        let nums = vec![42, 12, 88, 3, 15, 27, 99, 1];
        let mut vector = PersistentVector::new();
        for &n in &nums {
            vector = vector.push(Arc::new(n));
        }

        let sorted: Vec<i32> = vector.sort().iter().map(|value| *value).collect();
        assert_eq!(sorted, vec![1, 3, 12, 15, 27, 42, 88, 99]);

        let sorted_unstable: Vec<i32> = vector.sort_unstable().iter().map(|value| *value).collect();
        assert_eq!(sorted_unstable, vec![1, 3, 12, 15, 27, 42, 88, 99]);

        let sorted_by: Vec<i32> = vector
            .sort_by(|a, b| b.cmp(a))
            .iter()
            .map(|value| *value)
            .collect();
        assert_eq!(sorted_by, vec![99, 88, 42, 27, 15, 12, 3, 1]);

        let sorted_key: Vec<i32> = vector
            .sort_by_key(|&value| value % 10)
            .iter()
            .map(|value| *value)
            .collect();
        assert_eq!(*sorted_key.first().unwrap(), 1);

        let sorted_cached: Vec<i32> = vector
            .sort_by_cached_key(|&value| value.to_string())
            .iter()
            .map(|value| *value)
            .collect();
        assert_eq!(sorted_cached.len(), nums.len());
    }
}

#[cfg(test)]
mod stress_tests {
    use std::sync::Arc;

    use super::super::PersistentVector;

    #[test]
    fn test_random_operations_against_vector() {
        let mut persistent_vector = PersistentVector::new();
        let mut vector = Vec::new();

        let mut seed = 0x12345678u64;

        fn rand(seed: &mut u64) -> usize {
            *seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);

            (*seed >> 32) as usize
        }

        for _ in 0..10000 {
            match rand(&mut seed) % 5 {
                // push
                0 => {
                    let value = rand(&mut seed) as i32;

                    persistent_vector = persistent_vector.push(Arc::new(value));
                    vector.push(value);
                }

                // set
                1 => {
                    if !vector.is_empty() {
                        let index = rand(&mut seed) % vector.len();
                        let value = rand(&mut seed) as i32;

                        persistent_vector = persistent_vector.set(index, value).unwrap();
                        vector[index] = value;
                    }
                }

                // pop
                2 => {
                    if !vector.is_empty() {
                        persistent_vector = persistent_vector.pop().unwrap();
                        vector.pop();
                    }
                }

                // get
                3 => {
                    if !vector.is_empty() {
                        let index = rand(&mut seed) % vector.len();

                        assert_eq!(*persistent_vector.get(index).unwrap(), vector[index]);
                    }
                }

                // iterator check
                4 => {
                    let collected: Vec<_> = persistent_vector.iter().map(|value| *value).collect();

                    assert_eq!(collected, vector);
                }

                _ => unreachable!(),
            }

            assert_eq!(persistent_vector.len(), vector.len());

            for (i, value) in vector.iter().enumerate() {
                assert_eq!(*persistent_vector.get(i).unwrap(), *value);
            }
        }
    }

    #[test]
    fn test_large_tree_integrity() {
        let mut persistent_vector = PersistentVector::new();

        let count = 100_000;

        for i in 0..count {
            persistent_vector = persistent_vector.push(Arc::new(i));
        }

        assert_eq!(persistent_vector.len(), count);

        for i in 0..count {
            assert_eq!(*persistent_vector.get(i).unwrap(), i);
        }

        let collected: Vec<_> = persistent_vector.iter().map(|value| *value).collect();

        assert_eq!(collected.len(), count);

        assert_eq!(collected[0], 0);

        assert_eq!(collected[count - 1], count - 1);
    }

    #[test]
    fn test_persistence_after_many_versions() {
        let mut versions = Vec::new();

        let mut current = PersistentVector::new();

        for i in 0..1000 {
            current = current.push(Arc::new(i));
            versions.push(current.clone());
        }

        for (index, version) in versions.iter().enumerate() {
            assert_eq!(version.len(), index + 1);

            assert_eq!(*version.last().unwrap(), index);
        }
    }

    #[test]
    fn test_set_does_not_mutate_previous_version() {
        let mut original = PersistentVector::new();

        for i in 0..100 {
            original = original.push(Arc::new(i));
        }

        let modified = original.set(50, 999).unwrap();

        assert_eq!(*original.get(50).unwrap(), 50);

        assert_eq!(*modified.get(50).unwrap(), 999);

        for i in 0..100 {
            if i != 50 {
                assert_eq!(*original.get(i).unwrap(), *modified.get(i).unwrap());
            }
        }
    }

    #[test]
    fn test_iterator_exact_size_and_double_end() {
        let mut persistent_vector = PersistentVector::new();

        for i in 0..100 {
            persistent_vector = persistent_vector.push(Arc::new(i));
        }

        let mut iter = persistent_vector.iter();

        assert_eq!(iter.len(), 100);

        assert_eq!(*iter.next().unwrap(), 0);

        assert_eq!(*iter.next_back().unwrap(), 99);

        assert_eq!(iter.len(), 98);

        let rest: Vec<_> = iter.map(|value| *value).collect();

        assert_eq!(rest.len(), 98);
    }

    #[test]
    fn test_sort_preserves_original() {
        let mut persistent_vector = PersistentVector::new();

        for i in [5, 1, 9, 3, 7] {
            persistent_vector = persistent_vector.push(Arc::new(i));
        }

        let sorted = persistent_vector.sort();

        assert_eq!(
            persistent_vector
                .iter()
                .map(|value| *value)
                .collect::<Vec<_>>(),
            vec![5, 1, 9, 3, 7]
        );

        assert_eq!(
            sorted.iter().map(|value| *value).collect::<Vec<_>>(),
            vec![1, 3, 5, 7, 9]
        );
    }
}
