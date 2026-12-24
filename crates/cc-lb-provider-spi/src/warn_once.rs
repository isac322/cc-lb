use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};

const WORDS: usize = 64;

/// Limits a warning to one per name for the life of the process.
///
/// Names come from clients, so this keeps a fixed-size, lock-free set of name
/// hashes instead of the names. A name whose hash collides with an earlier one
/// is not reported, which only becomes likely after hundreds of names.
#[derive(Debug)]
pub struct WarnOnce([AtomicU64; WORDS]);

impl WarnOnce {
    /// Creates an empty set.
    #[allow(clippy::new_without_default)]
    pub const fn new() -> Self {
        Self([const { AtomicU64::new(0) }; WORDS])
    }

    /// Returns `true` for exactly one caller per name.
    pub fn first(&self, name: &str) -> bool {
        let mut hasher = DefaultHasher::new();
        name.hash(&mut hasher);
        let slot = hasher.finish() as usize % (WORDS * 64);
        let bit = 1 << (slot % 64);
        self.0[slot / 64].fetch_or(bit, Ordering::Relaxed) & bit == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn concurrent_callers_report_each_name_once() {
        let once = WarnOnce::new();
        for name in ["claude-opus-9", "claude-sonnet-9"] {
            let reports = std::thread::scope(|scope| {
                let callers = (0..8)
                    .map(|_| scope.spawn(|| once.first(name)))
                    .collect::<Vec<_>>();
                callers
                    .into_iter()
                    .map(|caller| u32::from(caller.join().unwrap()))
                    .sum::<u32>()
            });
            assert_eq!(reports, 1, "{name}");
        }
    }
}
