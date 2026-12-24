//! Highest request-event `seq` below which no event can still appear.
//!
//! `seq` is assigned at insert and becomes visible at commit, so the newest
//! visible `seq` can sit above one that is still uncommitted. Nothing visible
//! reveals that lower `seq`, but its writer holds `RowExclusiveLock` on the table
//! from before `nextval` until the transaction ends. A visible `seq` is
//! therefore settled once every writer seen right after reading it is gone.
//! Later writers can only take higher values.
//!
//! PostgreSQL drops a transaction from the running list before it releases its
//! locks, so a writer that is gone has a visible row or rolled back. `PREPARE
//! TRANSACTION` would replace the lock owner's ID; cc-lb never uses it. The read
//! must run on the primary, because a standby does not show these locks.

/// A visible `seq` waiting for the writers that were open when it was read.
#[derive(Clone, Debug)]
pub(super) struct Ceiling {
    seq: u64,
    writers: Vec<String>,
}

#[derive(Debug, Default)]
pub(crate) struct LiveCursor {
    settled: Option<u64>,
    pending: Option<Ceiling>,
}

impl LiveCursor {
    pub(super) fn settled(&self) -> Option<u64> {
        self.settled
    }

    pub(super) fn pending(&self) -> Option<Ceiling> {
        self.pending.clone()
    }

    /// Applies one read of `live_cursor.sql`. `checked` is the pending ceiling
    /// copied before that read: a ceiling stored during the read may list
    /// writers that opened after the read looked at the locks. `writers` is
    /// `None` when nothing is newer than the settled value.
    pub(super) fn observe(
        &mut self,
        checked: Option<Ceiling>,
        newest: u64,
        writers: Option<Vec<String>>,
    ) {
        let Some(writers) = writers else {
            self.settle(self.settled.unwrap_or(0));
            return;
        };
        if let Some(checked) = checked
            && !checked.writers.iter().any(|open| writers.contains(open))
        {
            self.settle(checked.seq);
        }
        if writers.is_empty() {
            self.settle(newest);
        } else if self.pending.is_none() && self.settled.is_none_or(|settled| settled < newest) {
            self.pending = Some(Ceiling {
                seq: newest,
                writers,
            });
        }
    }

    /// Settles the pending ceiling without waiting for its writers.
    pub(super) fn give_up(&mut self) -> Option<u64> {
        let seq = self.pending.as_ref()?.seq;
        self.settle(seq);
        self.settled
    }

    fn settle(&mut self, seq: u64) {
        let settled = self.settled.map_or(seq, |settled| settled.max(seq));
        self.settled = Some(settled);
        self.pending.take_if(|pending| pending.seq <= settled);
    }
}

#[cfg(test)]
mod tests {
    use super::LiveCursor;

    fn writers(ids: &[&str]) -> Option<Vec<String>> {
        Some(ids.iter().map(ToString::to_string).collect())
    }

    #[test]
    fn a_read_older_than_the_pending_ceiling_cannot_settle_it() {
        let mut cursor = LiveCursor::default();
        cursor.observe(None, 1, writers(&[]));
        // This caller starts before `b` opens and applies its result last.
        let stale = cursor.pending();
        cursor.observe(None, 3, writers(&["b"]));
        cursor.observe(stale, 1, writers(&[]));
        assert_eq!(cursor.settled(), Some(1));

        let checked = cursor.pending();
        cursor.observe(checked, 3, writers(&["c"]));
        assert_eq!(cursor.settled(), Some(3));
    }

    #[test]
    fn the_settled_value_never_decreases() {
        let mut cursor = LiveCursor::default();
        cursor.observe(None, 9, writers(&[]));
        cursor.observe(None, 4, writers(&[]));
        cursor.observe(None, 4, None);
        assert_eq!(cursor.settled(), Some(9));
    }

    #[test]
    fn giving_up_settles_the_first_ceiling_only() {
        let mut cursor = LiveCursor::default();
        cursor.observe(None, 2, writers(&["a"]));
        let checked = cursor.pending();
        cursor.observe(checked, 8, writers(&["a", "b"]));
        assert_eq!(cursor.settled(), None);
        assert_eq!(cursor.give_up(), Some(2));
        cursor.observe(None, 8, writers(&["b"]));
        assert_eq!(cursor.settled(), Some(2));
    }
}
