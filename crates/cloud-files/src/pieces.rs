//! How a content is cut for Windows: every piece begins at a multiple of 4 KiB and is a multiple of 4 KiB long, but for
//! the last, which ends where the file does.

/// What offsets and lengths are multiples of.
const PAGE: u64 = 4096;

/// How much goes at once. Between two of them a download can be ended.
pub(crate) const PIECE: usize = 1024 * 1024;

const _: () = assert!((PIECE as u64).is_multiple_of(PAGE));

/// The pieces of a content of `size` bytes: where each begins, and how long it is. None for an empty one.
pub(crate) fn pieces(size: u64) -> impl Iterator<Item = (u64, usize)> {
    let piece = PIECE as u64;
    (0..size.div_ceil(piece)).map(move |index| {
        let at = index * piece;
        // At most `PIECE`.
        (at, usize::try_from((size - at).min(piece)).unwrap_or(PIECE))
    })
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    proptest! {
        #[test]
        fn the_pieces_are_the_whole_content_in_order(size in 0..64 * 1024 * 1024_u64) {
            let mut end = 0;
            for (at, length) in pieces(size) {
                prop_assert_eq!(at, end);
                prop_assert_eq!(at % PAGE, 0);
                prop_assert!(length > 0 && length <= PIECE);
                end = at + length as u64;
                prop_assert!(end == size || end % PAGE == 0);
            }
            prop_assert_eq!(end, size);
        }
    }

    #[test]
    fn a_size_near_the_largest_is_no_problem() {
        let last = pieces(i64::MAX as u64).next();
        assert_eq!(last, Some((0, PIECE)));
        assert_eq!(pieces(0).count(), 0);
        assert_eq!(pieces(PIECE as u64 + 1).last(), Some((PIECE as u64, 1)));
    }
}
