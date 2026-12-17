/// `FunctionRegistry` table of function entries.
///
/// # Contract
/// - Discriminants are assigned sequentially starting at `0` in declaration order,
///   matching the exact index of each entry in `$registry_name`.
/// - Exposes `COUNT` as the total number of declared variants.
///
/// # Assumptions
/// - Every variant's discriminant (`variant as usize`) is a valid index into
///   `$registry_name.entries`.
///
/// # Exclusions
/// - Does not statically verify that runtime handler results match declared
///   signatures; their semantic consistency must be maintained separately.
#[macro_export]
macro_rules! define_function_registry {
    (
        $(#[$enum_meta:meta])*
        $vis:vis enum $enum_name:ident;
        $(#[$const_meta:meta])*
        $vis_reg:vis const $registry_name:ident;

        $(
            $(#[$function_meta:meta])*
            $function_name:ident => {
                signature: $signature:expr,
                function: $function:expr$(,)?
            }
        ),* $(,)?
    ) => {
        $(#[$enum_meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        $vis enum $enum_name {
            $(
                $(#[$function_meta])*
                $function_name,
            )*
        }

        impl $enum_name {
            pub(super) const COUNT: usize = [
                $(Self::$function_name),*
            ].len();
        }

        $(#[$const_meta])*
        $vis_reg const $registry_name: FunctionRegistry<{ $enum_name::COUNT }> =
            FunctionRegistry {
                entries: [
                    $(
                        FunctionEntry {
                            signature: $signature,
                            function: $function,
                        },
                    )*
                ],
            };
    };
}
