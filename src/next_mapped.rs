//! **The next mapped page at or above an address, in a bounded number of reads**: the walk behind a
//! listing that resumes from an address rather than from a position in some other record.
//!
//! A listing that holds a lock while it reads must stop after a fixed amount of work, or one call
//! over a space full of empty tables holds the lock for as long as the space is large. So the walk
//! counts every entry it reads, the descent included, and when the count reaches the caller's
//! budget before a mapped page turns up it answers [`NextMapped::Gap`]: nothing is mapped from the
//! address it was given up to the one it names, and a later call resumes there. OpenBSD's
//! `sysctl(KERN_PROC_VMMAP)` resumes the same way, from the start address the caller hands back.

use memory_address_kinds::{PhysicalMemoryAddress, VirtualCpuAddress};

use super::*;

/// What [`Mapper::next_mapped`] found at or above the address it was given.
///
/// Name: provisional, minted 2026-12-10 (UTC).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum NextMapped<V = VirtualCpuAddress> {
    /// The first mapped page at or above the address: its page-aligned virtual address and the
    /// flags of the leaf that maps it. A page inside a block names the block's flags.
    Page {
        /// The page's virtual address.
        virtual_address: V,
        /// The leaf's flags, decoded by the format.
        flags: Flags,
    },
    /// The budget ran out first. Nothing is mapped from the address given up to `resume`, which
    /// is page-aligned and above the address given, so a walk that resumes there makes progress.
    Gap {
        /// Where the next call resumes.
        resume: V,
    },
    /// Nothing is mapped from the address given to the end of the low half that may be mapped
    /// ([`PageFormat::LOW_HALF_MAPPING_END`]).
    End,
}

/// **The walk itself, over any way of reading an entry**, so the proofs can hand it tables made of
/// unconstrained words and the [`Mapper`] can hand it real ones. `read(table, index)` is the entry
/// at `index` of the table at physical address `table`; the walk calls it at most `budget` times,
/// and never fewer than [`PageFormat::LEVELS`] times when the walk needs that many, since a smaller
/// budget could stop before the first entry it reads moves the address on.
///
/// `cursor` must be page-aligned, in the low half, and at or below
/// [`PageFormat::LOW_HALF_MAPPING_END`]; the end itself answers [`NextMapped::End`]. Refuses a
/// cursor in the other half with [`Error::WrongHalf`], one in neither half with
/// [`Error::NotCanonical`], one inside the low half but above
/// [`PageFormat::LOW_HALF_MAPPING_END`] with [`Error::ReservedPage`], and a misaligned one with
/// [`Error::VirtualAddressMisaligned`].
pub(crate) fn next_mapped_in<F: PageFormat>(
    root: PhysicalMemoryAddress,
    cursor: u64,
    budget: usize,
    mut read: impl FnMut(PhysicalMemoryAddress, usize) -> u64,
) -> Result<NextMapped<u64>, Error> {
    // The end can lie one past the half itself (aarch64's is 2^48), so it is answered first.
    if cursor == F::LOW_HALF_MAPPING_END {
        return Ok(NextMapped::End);
    }
    if !F::is_in_half(Half::Low, cursor) {
        return Err(if F::is_in_half(Half::High, cursor) {
            Error::WrongHalf
        } else {
            Error::NotCanonical
        });
    }
    if cursor > F::LOW_HALF_MAPPING_END {
        return Err(Error::ReservedPage);
    }
    if !cursor.is_multiple_of(PAGE_SIZE) {
        return Err(Error::VirtualAddressMisaligned);
    }
    const {
        assert!(F::LEVELS <= MAXIMUM_LEVELS);
    }
    let budget = budget.max(F::LEVELS);
    // The table read at each level on the way down to `virtual_address`; `tables[0]` is the root.
    let mut tables = [PhysicalMemoryAddress::new(0); MAXIMUM_LEVELS];
    tables[0] = root;
    let mut level = 0;
    let mut virtual_address = cursor;
    let mut examined = 0;
    loop {
        if virtual_address >= F::LOW_HALF_MAPPING_END {
            return Ok(NextMapped::End);
        }
        if examined == budget {
            return Ok(NextMapped::Gap {
                resume: virtual_address,
            });
        }
        let entry = read(tables[level], F::index(virtual_address, level));
        examined += 1;
        if !F::is_present(entry) {
            // Nothing below this entry: step over the whole span it covers, and climb out of every
            // table whose last entry that was, so the next read is the entry after it.
            let span = PAGE_SIZE << (9 * (F::LEVELS - 1 - level));
            virtual_address = (virtual_address & !(span - 1)) + span;
            while level > 0 && F::index(virtual_address, level) == 0 {
                level -= 1;
            }
        } else if level == F::LEVELS - 1 || F::is_block(entry) {
            return Ok(NextMapped::Page {
                virtual_address,
                flags: F::leaf_flags(entry),
            });
        } else {
            level += 1;
            tables[level] = F::entry_physical_address(entry);
        }
    }
}

/// The most levels any format here walks. `Mapper::walk`'s own bound has a spare; this one does
/// not need one, since the assertion in [`next_mapped_in`] names a format that outgrows it.
const MAXIMUM_LEVELS: usize = 4;

impl<A, P, F, V> Mapper<A, P, F, V>
where
    A: FnMut() -> Option<PhysicalMemoryAddress>,
    P: Fn(PhysicalMemoryAddress) -> *mut PageTable,
    F: PageFormat,
    V: VirtualAddressKind,
{
    /// **The first page mapped at or above `cursor`, reading at most `budget` entries**, the
    /// descent included. A budget below [`PageFormat::LEVELS`] counts as `LEVELS`, so every call
    /// that does not find a page moves past at least one.
    ///
    /// # Errors
    ///
    /// - [`Error::MapperHalfNotLow`]: `self.half()` is not [`Half::Low`].
    /// - [`Error::WrongHalf`]: `cursor` is in the other half.
    /// - [`Error::NotCanonical`]: `cursor` is canonical to neither half.
    /// - [`Error::ReservedPage`]: `cursor` is in the low half above
    ///   [`PageFormat::LOW_HALF_MAPPING_END`] (for example `Ia32e`'s reserved top page).
    /// - [`Error::VirtualAddressMisaligned`]: `cursor` is not page-aligned.
    ///
    /// A `cursor` equal to [`PageFormat::LOW_HALF_MAPPING_END`] answers `Ok(NextMapped::End)`.
    #[doc = include_str!("next_mapped/next_mapped.md")]
    ///
    /// Name: provisional, minted 2026-12-10 (UTC).
    pub fn next_mapped(&self, cursor: V, budget: usize) -> Result<NextMapped<V>, Error> {
        if self.half() != Half::Low {
            return Err(Error::MapperHalfNotLow);
        }
        let found = next_mapped_in::<F>(self.root(), cursor.get(), budget, |table, index| {
            // SAFETY: `table` is the root or an address a present table entry named on the way
            // down, so a page-aligned table, per the type's contract.
            unsafe { (*(self.physical_to_pointer)(table)).entries()[index] }
        })?;
        Ok(match found {
            NextMapped::Page {
                virtual_address,
                flags,
            } => NextMapped::Page {
                virtual_address: V::new(virtual_address),
                flags,
            },
            NextMapped::Gap { resume } => NextMapped::Gap {
                resume: V::new(resume),
            },
            NextMapped::End => NextMapped::End,
        })
    }
}

/// **The two properties a listing rests on, for every set of tables**: a call reads at most its
/// budget, and a gap it answers has nothing mapped below where it resumes. The tables are eight
/// unconstrained words that every read lands in, by table and index, so any shape of tree the
/// format can express (and many it cannot) is in reach of a bounded walk, and the budget stays
/// small enough for the solver; the walk does the same work per read at any budget.
#[cfg(kani)]
mod verification {
    use super::*;

    /// The entry at `index` of the table at `table`, in a world of eight words.
    fn read(words: &[u64; 8], table: PhysicalMemoryAddress, index: usize) -> u64 {
        words[((table.get() >> 12) as usize ^ index) & 7]
    }

    /// Does `virtual_address` translate, by the format's own levels, in the same world? Written
    /// apart from the walk under proof, so it is a reference rather than a restatement.
    fn translates<F: PageFormat>(
        words: &[u64; 8],
        root: PhysicalMemoryAddress,
        virtual_address: u64,
    ) -> bool {
        let mut table = root;
        for level in 0..F::LEVELS {
            let entry = read(words, table, F::index(virtual_address, level));
            if !F::is_present(entry) {
                return false;
            }
            if level == F::LEVELS - 1 || F::is_block(entry) {
                return true;
            }
            table = F::entry_physical_address(entry);
        }
        false
    }

    fn any_cursor<F: PageFormat>() -> u64 {
        let cursor: u64 = kani::any();
        kani::assume(cursor.is_multiple_of(PAGE_SIZE) && cursor <= F::LOW_HALF_MAPPING_END);
        cursor
    }

    /// Falsification: replayable `falsifications/next_mapped.verification.a_call_reads_at_most_its_budget.patch`
    /// **A call reads at most its budget**, for every set of tables, every cursor and every budget
    /// from the format's depth up.
    #[kani::proof]
    #[kani::unwind(12)]
    fn a_call_reads_at_most_its_budget() {
        let words: [u64; 8] = kani::any();
        let root = PhysicalMemoryAddress::new(kani::any());
        let cursor = any_cursor::<Aarch64>();
        let budget: usize = kani::any();
        kani::assume((Aarch64::LEVELS..=7).contains(&budget));
        let mut reads = 0usize;
        let _ = next_mapped_in::<Aarch64>(root, cursor, budget, |table, index| {
            reads += 1;
            read(&words, table, index)
        });
        assert!(reads <= budget, "a call read past its budget");
    }

    /// Falsification: replayable `falsifications/next_mapped.verification.a_gap_has_nothing_mapped_below_its_resume.patch`
    /// **A gap resumes above the cursor, on a page, inside the half, and nothing is mapped from the
    /// cursor up to it**, for every set of tables, cursor and budget.
    #[kani::proof]
    #[kani::unwind(12)]
    fn a_gap_has_nothing_mapped_below_its_resume() {
        let words: [u64; 8] = kani::any();
        let root = PhysicalMemoryAddress::new(kani::any());
        let cursor = any_cursor::<Aarch64>();
        let budget: usize = kani::any();
        kani::assume(budget <= 7);
        let found = next_mapped_in::<Aarch64>(root, cursor, budget, |table, index| {
            read(&words, table, index)
        });
        if let Ok(NextMapped::Gap { resume }) = found {
            assert!(resume > cursor, "a gap that does not move on");
            assert!(resume.is_multiple_of(PAGE_SIZE), "a resume off a page");
            assert!(
                resume <= Aarch64::LOW_HALF_MAPPING_END,
                "a resume past the half"
            );
            let below: u64 = kani::any();
            kani::assume(below >= cursor && below < resume);
            assert!(
                !translates::<Aarch64>(&words, root, below),
                "a gap stepped over a mapped page"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    const fn virtual_cpu(value: u64) -> VirtualCpuAddress {
        VirtualCpuAddress::new(value)
    }

    const fn physical(value: u64) -> PhysicalMemoryAddress {
        PhysicalMemoryAddress::new(value)
    }

    /// Real tables in host memory, `Mapper`'s own doctest harness, for format `F`.
    struct Tables {
        frames: RefCell<Vec<*mut PageTable>>,
    }

    impl Tables {
        fn new() -> Self {
            Self {
                frames: RefCell::new(Vec::new()),
            }
        }

        fn fresh(&self) -> PhysicalMemoryAddress {
            let p = Box::into_raw(Box::new(PageTable::new()));
            self.frames.borrow_mut().push(p);
            PhysicalMemoryAddress::new(p as u64)
        }

        #[allow(clippy::type_complexity)] // the allocator is an opaque closure borrowing `self`.
        fn mapper<F: PageFormat>(
            &self,
        ) -> Mapper<
            impl FnMut() -> Option<PhysicalMemoryAddress> + '_,
            fn(PhysicalMemoryAddress) -> *mut PageTable,
            F,
        > {
            let root = self.fresh();
            let to_pointer = (|a: PhysicalMemoryAddress| a.get() as *mut PageTable)
                as fn(PhysicalMemoryAddress) -> *mut PageTable;
            // SAFETY: a fresh zeroed aligned root; host addresses stand for physical ones.
            unsafe { Mapper::new(root, Half::Low, move || Some(self.fresh()), to_pointer) }
        }
    }

    impl Drop for Tables {
        fn drop(&mut self) {
            for p in self.frames.borrow_mut().drain(..) {
                // SAFETY: each came from `Box::into_raw` once.
                unsafe { drop(Box::from_raw(p)) };
            }
        }
    }

    /// Every page from `cursor` on, by calling `next_mapped` with `budget` until it ends, with the
    /// number of calls it took.
    fn listing<A, P, F>(m: &Mapper<A, P, F>, budget: usize) -> (Vec<(u64, Flags)>, usize)
    where
        A: FnMut() -> Option<PhysicalMemoryAddress>,
        P: Fn(PhysicalMemoryAddress) -> *mut PageTable,
        F: PageFormat,
    {
        let (mut cursor, mut pages, mut calls) = (0, Vec::new(), 0);
        loop {
            calls += 1;
            match m.next_mapped(virtual_cpu(cursor), budget).unwrap() {
                NextMapped::Page {
                    virtual_address,
                    flags,
                } => {
                    let virtual_address = virtual_address.get();
                    assert!(virtual_address >= cursor, "a page below the cursor");
                    pages.push((virtual_address, flags));
                    // No test maps this many, so a walk that invents pages fails here and does
                    // not list a whole half one page at a time.
                    assert!(pages.len() <= 64, "more pages than any test maps");
                    cursor = virtual_address + PAGE_SIZE;
                }
                NextMapped::Gap { resume } => {
                    let resume = resume.get();
                    assert!(resume > cursor, "a gap that does not move on");
                    cursor = resume;
                }
                NextMapped::End => return (pages, calls),
            }
        }
    }

    fn lists_every_page_in_order<F: PageFormat>() {
        let tables = Tables::new();
        let mut m = tables.mapper::<F>();
        let wanted = [
            (0x0, Flags::user_read_only_data()),
            (0x40_0000, Flags::user_code()),
            (0x40_1000, Flags::user_code()),
            (0x7f_f000, Flags::user_data()),
            (0x1_0000_0000, Flags::user_data()),
            (F::LOW_HALF_MAPPING_END - 2 * PAGE_SIZE, Flags::user_data()),
        ];
        // Mapped out of order, so an answer in rising order comes from the walk.
        for &(virtual_address, flags) in wanted.iter().rev() {
            m.map(
                virtual_cpu(virtual_address),
                physical(0x8000_0000 + virtual_address % 0x1000_0000),
                flags,
            )
            .unwrap();
        }
        for budget in [F::LEVELS, 7, 512] {
            assert_eq!(listing(&m, budget).0, wanted, "budget {budget}");
        }
    }

    /// **Every page a space maps is listed once, in rising address order, whatever the budget**,
    /// from the first page of the half to the last one a format lets a space map.
    #[test]
    fn every_page_is_listed_once_in_rising_order() {
        lists_every_page_in_order::<Aarch64>();
        lists_every_page_in_order::<Sv39>();
        lists_every_page_in_order::<Ia32e>();
    }

    /// **The budget counts the descent**: a call with exactly `LEVELS` reads finds a page at the
    /// cursor, and one with `LEVELS - 1` is raised to `LEVELS` rather than answering a gap that
    /// does not move.
    #[test]
    fn the_budget_counts_the_descent_and_never_falls_below_it() {
        let tables = Tables::new();
        let mut m = tables.mapper::<Aarch64>();
        m.map(
            virtual_cpu(0x40_0000),
            physical(0x8000_0000),
            Flags::user_data(),
        )
        .unwrap();
        for budget in [0, 1, 3, 4] {
            assert!(
                matches!(
                    m.next_mapped(virtual_cpu(0x40_0000), budget),
                    Ok(NextMapped::Page { virtual_address, .. })
                        if virtual_address == virtual_cpu(0x40_0000)
                ),
                "budget {budget}"
            );
        }
        // One page on, four reads find the next leaf slot empty and stop.
        assert_eq!(
            m.next_mapped(virtual_cpu(0x40_1000), 4),
            Ok(NextMapped::Gap {
                resume: virtual_cpu(0x40_2000)
            })
        );
    }

    /// **A call reads at most its budget**, counted at the reader: a walk over one table of 512
    /// empty leaf slots needs more than one call of 512.
    #[test]
    fn a_call_reads_at_most_its_budget() {
        let tables = Tables::new();
        let mut m = tables.mapper::<Sv39>();
        // Builds the tables down to the 2 MiB span holding 0x20_0000, then empties it.
        m.map(
            virtual_cpu(0x20_0000),
            physical(0x8000_0000),
            Flags::user_data(),
        )
        .unwrap();
        m.unmap(virtual_cpu(0x20_0000)).unwrap().1.flush(|_| {});
        m.map(
            virtual_cpu(0x40_0000),
            physical(0x8000_0000),
            Flags::user_data(),
        )
        .unwrap();
        for budget in [3, 4, 5, 100, 512] {
            let reads = RefCell::new(0usize);
            let found = next_mapped_in::<Sv39>(m.root(), 0x20_0000, budget, |table, index| {
                *reads.borrow_mut() += 1;
                // SAFETY: as in `next_mapped`.
                unsafe { (*(table.get() as *mut PageTable)).entries()[index] }
            })
            .unwrap();
            assert!(
                *reads.borrow() <= budget.max(Sv39::LEVELS),
                "budget {budget}"
            );
            if budget < 512 + 3 {
                assert!(matches!(found, NextMapped::Gap { .. }), "budget {budget}");
            }
        }
    }

    /// **A gap names where to resume and nothing below it is mapped**, and the next call carries
    /// on from there to the page past the empty table.
    #[test]
    fn a_gap_resumes_where_it_stopped() {
        let tables = Tables::new();
        let mut m = tables.mapper::<Aarch64>();
        m.map(
            virtual_cpu(0x20_0000),
            physical(0x8000_0000),
            Flags::user_data(),
        )
        .unwrap();
        m.unmap(virtual_cpu(0x20_0000)).unwrap().1.flush(|_| {});
        m.map(
            virtual_cpu(0x40_0000),
            physical(0x8000_0000),
            Flags::user_code(),
        )
        .unwrap();
        // Three reads down, then 509 empty leaf slots of the emptied table's 512.
        let Ok(NextMapped::Gap { resume }) = m.next_mapped(virtual_cpu(0x20_0000), 512) else {
            panic!("an empty table of 512 slots fitted in one call of 512 reads");
        };
        assert_eq!(resume, virtual_cpu(0x20_0000 + 509 * PAGE_SIZE));
        for virtual_address in (0x20_0000..resume.get()).step_by(PAGE_SIZE as usize) {
            assert!(
                m.translate(virtual_cpu(virtual_address)).is_none(),
                "{virtual_address:#x} is mapped below the resume"
            );
        }
        assert_eq!(
            m.next_mapped(resume, 512),
            Ok(NextMapped::Page {
                virtual_address: virtual_cpu(0x40_0000),
                flags: Flags::user_code()
            })
        );
    }

    /// **The cursor's edges**: 0 is the first place to look, the end of the half answers `End`,
    /// and a misaligned cursor, one past the end, one in the kernel's half, one canonical to
    /// neither half and a high-half mapper are each refused with their own cause.
    #[test]
    fn the_cursor_edges_are_answered_or_refused() {
        let tables = Tables::new();
        let m = tables.mapper::<Ia32e>();
        assert_eq!(m.next_mapped(virtual_cpu(0), 512), Ok(NextMapped::End));
        let end = Ia32e::LOW_HALF_MAPPING_END;
        assert_eq!(m.next_mapped(virtual_cpu(end), 512), Ok(NextMapped::End));
        // Where the end is one past the low half, it still answers the end.
        let a = tables.mapper::<Aarch64>();
        let a_end = Aarch64::LOW_HALF_MAPPING_END;
        assert_eq!(a.next_mapped(virtual_cpu(a_end), 512), Ok(NextMapped::End));
        assert_eq!(
            a.next_mapped(virtual_cpu(a_end + PAGE_SIZE), 512),
            Err(Error::NotCanonical)
        );
        assert_eq!(
            m.next_mapped(virtual_cpu(end - PAGE_SIZE), 512),
            Ok(NextMapped::End)
        );
        assert_eq!(
            m.next_mapped(virtual_cpu(0x1001), 512),
            Err(Error::VirtualAddressMisaligned)
        );
        // x86_64's end is one page short of the half, so an address in that last page is inside
        // the half yet past the end: it is refused as a reserved page before its alignment counts.
        assert_eq!(
            m.next_mapped(virtual_cpu(end + 1), 512),
            Err(Error::ReservedPage)
        );
        assert_eq!(
            m.next_mapped(virtual_cpu(end + PAGE_SIZE), 512),
            Err(Error::NotCanonical)
        );
        assert_eq!(
            m.next_mapped(virtual_cpu(0xffff_8000_0000_0000), 512),
            Err(Error::WrongHalf)
        );
        let root = tables.fresh();
        let to_pointer = (|a: PhysicalMemoryAddress| a.get() as *mut PageTable)
            as fn(PhysicalMemoryAddress) -> *mut PageTable;
        // SAFETY: as in `Tables::mapper`.
        let high: Mapper<_, _, Ia32e> =
            unsafe { Mapper::new(root, Half::High, || None, to_pointer) };
        assert_eq!(
            high.next_mapped(virtual_cpu(0), 512),
            Err(Error::MapperHalfNotLow)
        );

        // The IOMMU formats have no high half: the ceiling answers `End` and the next page
        // answers `NotCanonical`.
        let vtd = tables.mapper::<Vtd>();
        assert_eq!(
            vtd.next_mapped(virtual_cpu(1 << 48), 512),
            Ok(NextMapped::End)
        );
        assert_eq!(
            vtd.next_mapped(virtual_cpu((1 << 48) + PAGE_SIZE), 512),
            Err(Error::NotCanonical)
        );
        let amd_vi = tables.mapper::<AmdVi>();
        assert_eq!(
            amd_vi.next_mapped(virtual_cpu(1 << 48), 512),
            Ok(NextMapped::End)
        );
        assert_eq!(
            amd_vi.next_mapped(virtual_cpu((1 << 48) + PAGE_SIZE), 512),
            Err(Error::NotCanonical)
        );
    }

    /// **A block is a page at the cursor**: a cursor inside a 2 MiB block names the page it falls
    /// in, with the block's flags, and the next page is in the block too.
    #[test]
    fn a_page_inside_a_block_is_named_at_the_cursor() {
        let tables = Tables::new();
        let mut m = tables.mapper::<Aarch64>();
        m.map_block(
            virtual_cpu(0x20_0000),
            physical(0x8000_0000),
            PageSize::TwoMebibytes,
            Flags::user_data(),
        )
        .unwrap();
        assert_eq!(
            m.next_mapped(virtual_cpu(0x20_3000), 512),
            Ok(NextMapped::Page {
                virtual_address: virtual_cpu(0x20_3000),
                flags: Flags::user_data()
            })
        );
        assert_eq!(
            m.next_mapped(virtual_cpu(0x1000), 512),
            Ok(NextMapped::Page {
                virtual_address: virtual_cpu(0x20_0000),
                flags: Flags::user_data()
            })
        );
    }
}
