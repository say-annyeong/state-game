/// Generates a `#[repr(usize)]` function enum alongside a compile-time
/// `FunctionRegistry` table of signature builders.
///
/// # Contract
/// - Discriminants are assigned sequentially starting at `0` in declaration order,
///   matching the exact index of each builder in `$registry_name`.
/// - Exposes `COUNT` as the total number of declared variants.
///
/// # Assumptions
/// - Every variant's discriminant (`variant as usize`) is a valid index into
///   `$registry_name.builders`.
///
/// # Exclusions
/// - Does not verify that VM runtime dispatch arms match the declared
///   signatures; runtime dispatch parity must be maintained separately.
#[macro_export]
macro_rules! define_function_registry {
    (
        $(#[$meta:meta])*
        $vis:vis enum $enum_name:ident;
        $vis_reg:vis const $registry_name:ident;

        $(
            $function_name:ident => $builder:tt
        ),* $(,)?
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        $vis enum $enum_name {
            $(
                $function_name,
            )*
        }

        impl $enum_name {
            pub(super) const COUNT: usize = [
                $(
                    stringify!($function_name)
                ),*
            ].len();
        }

        $vis_reg const $registry_name: FunctionRegistry<{ $enum_name::COUNT }> =
            FunctionRegistry {
                builders: [
                    $(
                        $builder,
                    )*
                ],
            };
    };
}
