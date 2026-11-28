/// Retries `to_try` up to a fixed maximum of 5 attempts, returning immediately on
/// the first `Ok` or returning the final `Err` if all attempts fail.
///
/// # Constraints
/// - Maximum retry count is fixed at `5` (`CAN_TRY_COUNT`).
///
/// # Assumptions
/// - `to_try` is idempotent or safely repeatable across failed attempts.
///
/// # Exclusions
/// - Does not insert backoff delays or distinguish transient vs permanent errors.
pub fn try_until<T, E, F: FnMut() -> Result<T, E>>(mut to_try: F) -> Result<T, E> {
    const CAN_TRY_COUNT: usize = 5;
    for i in 1..=CAN_TRY_COUNT {
        match to_try() {
            Ok(v) => return Ok(v),
            Err(e) => {
                if i == CAN_TRY_COUNT {
                    return Err(e);
                }
            }
        }
    }

    unreachable!()
}
