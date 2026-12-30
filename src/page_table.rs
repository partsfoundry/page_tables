//! **One 4 KiB table of 512 entries**, the unit every format's walk descends through.

/// Entries per table. 4096 bytes / 8 bytes. The same for every format we support.
pub const ENTRIES: usize = 512;

/// A page table: one 4 KiB frame of entries.
///
/// `repr(C, align(4096))` matters. Every format takes the entry's high bits as the next table's
/// address and assumes the low 12 are zero, so a table must be page-aligned. This alignment is also
/// what lets the host tests allocate real, correctly-aligned tables.
///
/// # Examples
///
/// ```
/// use page_tables::{ENTRIES, PageTable};
///
/// let table = PageTable::new();
/// assert_eq!(table.entries().len(), ENTRIES);
/// assert_eq!(PageTable::default(), PageTable::new());
/// ```
#[repr(C, align(4096))]
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct PageTable {
    entries: [u64; ENTRIES],
}

impl core::fmt::Debug for PageTable {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("PageTable").finish_non_exhaustive()
    }
}

impl Default for PageTable {
    fn default() -> Self {
        Self::new()
    }
}

impl PageTable {
    /// A table of all-zero entries: every slot not-present.
    pub const fn new() -> Self {
        Self {
            entries: [0; ENTRIES],
        }
    }

    /// The raw entries, in the format's own encoding, for reading only. Decode with the
    /// `PageFormat` in use rather than reading these directly.
    ///
    /// Name: provisional, minted 2026-12-28 (UTC).
    pub const fn entries(&self) -> &[u64; ENTRIES] {
        &self.entries
    }

    /// The raw entries, for the mapper to write.
    pub(crate) fn entries_mut(&mut self) -> &mut [u64; ENTRIES] {
        &mut self.entries
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **A default table maps nothing.** A table is built before it is linked into a walk, and an
    /// entry left over from anything would be a translation nobody asked for. `Default` is how a
    /// collection of tables gets made, so it has to agree with `new`: every entry zero.
    #[test]
    fn a_default_table_holds_no_entry() {
        let table = PageTable::default();
        assert!(table.entries().iter().all(|&e| e == 0));
        assert_eq!(table.entries(), PageTable::new().entries());
    }
}
