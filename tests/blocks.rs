//! Blocks (2 MiB and 1 GiB leaves) in real tables, on the host, for every CPU format.
//!
//! The same trick as `mapping.rs`: a `Box<PageTable>` is 4 KiB-aligned and its address serves as a
//! "physical" frame. Blocks never dereference the address they map, so the mapped `physical_address`s here are
//! plain numbers; only the tables are real memory.
//!
//! Generic over the format, because the point of `PageFormat::block_entry` and `is_block` is that
//! the one walk in `Mapper` handles blocks for all three, and a test that ran on one format would
//! say nothing about the other two encodings, which differ (aarch64 clears a bit, x86 sets one,
//! Sv39 changes nothing but the level).

use std::cell::{Cell, RefCell};

use memory_address_kinds::{PhysicalMemoryAddress, VirtualCpuAddress};
use page_tables::{
    Aarch64, AmdVi, Error, Flags, Half, Ia32e, Mapper, PAGE_SIZE, PageFormat, PageSize, PageTable,
    Sv39, Sv39Mae, TranslationLookasideBufferFlush, Vtd,
};

const fn virtual_cpu(value: u64) -> VirtualCpuAddress {
    VirtualCpuAddress::new(value)
}

const fn physical(value: u64) -> PhysicalMemoryAddress {
    PhysicalMemoryAddress::new(value)
}

/// **Discharge `flush` without invalidating**, and the one place this file argues
/// [`TranslationLookasideBufferFlush::assume_no_stale_entry`]'s contract. Every table here lives on the host heap and is
/// never installed in a translation table base register (TTBR), `satp` or control register 3 (CR3), so no hardware has walked it and no TLB can hold an
/// entry for it.
fn never_installed(flush: TranslationLookasideBufferFlush) {
    // SAFETY: see this function's doc; a host test's tables are never walked by hardware.
    unsafe { flush.assume_no_stale_entry() }
}

/// The pretend frame allocator. **The mapper borrows it**, so the borrow checker, not a guard a
/// test has to remember to bind, is what keeps the tables alive until the mapper is gone and frees
/// them afterwards (the shape of `src/domain.rs`'s fixture).
struct Pool {
    tables: RefCell<Vec<*mut PageTable>>,
    budget: Cell<usize>,
}

impl Pool {
    fn new(budget: usize) -> Self {
        Pool {
            tables: RefCell::new(Vec::new()),
            budget: Cell::new(budget),
        }
    }

    fn fresh(&self) -> Option<PhysicalMemoryAddress> {
        if self.budget.get() == 0 {
            return None;
        }
        self.budget.set(self.budget.get() - 1);
        let p = Box::into_raw(Box::new(PageTable::new()));
        self.tables.borrow_mut().push(p);
        Some(physical(p.addr() as u64))
    }

    /// The table this pool owns at `physical_address`, as the pointer `Box::into_raw` returned, so
    /// the mapper writes through a pointer that keeps its provenance and Miri has no
    /// integer-to-pointer cast to warn about. Panics on any other address.
    fn pointer(&self, physical_address: PhysicalMemoryAddress) -> *mut PageTable {
        self.tables
            .borrow()
            .iter()
            .copied()
            .find(|p| p.addr() as u64 == physical_address.get())
            .unwrap_or_else(|| {
                panic!(
                    "no table of this pool sits at {:#x}",
                    physical_address.get()
                )
            })
    }

    /// How many tables the mapper has taken, root included.
    fn used(&self) -> usize {
        self.tables.borrow().len()
    }

    #[allow(clippy::type_complexity)]
    fn mapper<F: PageFormat>(
        &self,
        half: Half,
    ) -> Mapper<
        impl FnMut() -> Option<PhysicalMemoryAddress> + '_,
        impl Fn(PhysicalMemoryAddress) -> *mut PageTable + '_,
        F,
    > {
        let root = self.fresh().expect("no budget for a root");
        // SAFETY: `root` is fresh, zeroed and 4 KiB-aligned; `pointer` returns the pool's own
        // pointer to every table it holds, which is right because these "physical" addresses are
        // host addresses.
        unsafe {
            Mapper::new(
                root,
                half,
                move || self.fresh(),
                move |physical_address| self.pointer(physical_address),
            )
        }
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        for p in self.tables.borrow_mut().drain(..) {
            // SAFETY: each `p` came from `Box::into_raw` in `fresh`, registered exactly once.
            unsafe { drop(Box::from_raw(p)) };
        }
    }
}

const TWO_MEBIBYTES: u64 = 2 << 20;
const ONE_GIBIBYTE: u64 = 1 << 30;

/// A low-half address every format can name: 1 GiB aligned, well under Sv39's 256 GiB half.
const VIRTUAL_ADDRESS: u64 = 4 * ONE_GIBIBYTE;
/// A physical address different from `VIRTUAL_ADDRESS`, so a translation that forgot the offset or used the
/// virtual address shows up.
const PHYSICAL_ADDRESS: u64 = 7 * ONE_GIBIBYTE;

fn a_block_translates_with_its_offset<F: PageFormat>() {
    let pool = Pool::new(8);
    let mut m = pool.mapper::<F>(Half::Low);
    for (size, flags) in [
        (PageSize::TwoMebibytes, Flags::user_data()),
        (PageSize::OneGibibyte, Flags::user_read_only_data()),
    ] {
        let virtual_address = VIRTUAL_ADDRESS
            + if size == PageSize::TwoMebibytes {
                0
            } else {
                ONE_GIBIBYTE
            };
        m.map_block(
            virtual_cpu(virtual_address),
            physical(PHYSICAL_ADDRESS),
            size,
            flags,
        )
        .unwrap();
        for off in [
            0,
            PAGE_SIZE,
            size.size_bytes() / 2 + 0x123,
            size.size_bytes() - 1,
        ] {
            assert_eq!(
                m.translate(virtual_cpu(virtual_address + off)),
                Some((physical(PHYSICAL_ADDRESS + off), flags)),
                "{size:?} at offset {off:#x}"
            );
        }
        assert_eq!(
            m.translate(virtual_cpu(virtual_address + size.size_bytes())),
            None,
            "{size:?} overran"
        );
    }
}

#[test]
fn a_block_translates_with_its_offset_on_every_format() {
    a_block_translates_with_its_offset::<Aarch64>();
    a_block_translates_with_its_offset::<Sv39>();
    a_block_translates_with_its_offset::<Ia32e>();
}

/// **Only a table is ever cut.** `unlink_table` asked for the frame a leaf or a block maps
/// answers `None` and leaves the mapping in force: the walk stops at a block, and it never reads
/// the last level, where every entry is a leaf.
fn a_leaf_or_a_block_is_never_cut_as_a_table<F: PageFormat>() {
    let pool = Pool::new(8);
    let mut m = pool.mapper::<F>(Half::Low);
    let flags = Flags::user_data();
    m.map(
        virtual_cpu(VIRTUAL_ADDRESS),
        physical(PHYSICAL_ADDRESS),
        flags,
    )
    .unwrap();
    m.map_block(
        virtual_cpu(VIRTUAL_ADDRESS + ONE_GIBIBYTE),
        physical(PHYSICAL_ADDRESS),
        PageSize::OneGibibyte,
        flags,
    )
    .unwrap();
    assert!(
        m.unlink_table(virtual_cpu(VIRTUAL_ADDRESS), physical(PHYSICAL_ADDRESS))
            .is_none(),
        "a 4 KiB leaf"
    );
    assert!(
        m.unlink_table(
            virtual_cpu(VIRTUAL_ADDRESS + ONE_GIBIBYTE),
            physical(PHYSICAL_ADDRESS)
        )
        .is_none(),
        "a 1 GiB block"
    );
    assert_eq!(
        m.translate(virtual_cpu(VIRTUAL_ADDRESS)),
        Some((physical(PHYSICAL_ADDRESS), flags))
    );
    assert_eq!(
        m.translate(virtual_cpu(VIRTUAL_ADDRESS + ONE_GIBIBYTE)),
        Some((physical(PHYSICAL_ADDRESS), flags))
    );
}

#[test]
fn a_leaf_or_a_block_is_never_cut_as_a_table_on_every_format() {
    a_leaf_or_a_block_is_never_cut_as_a_table::<Aarch64>();
    a_leaf_or_a_block_is_never_cut_as_a_table::<Sv39>();
    a_leaf_or_a_block_is_never_cut_as_a_table::<Sv39Mae>();
    a_leaf_or_a_block_is_never_cut_as_a_table::<Ia32e>();
}

/// **A page cannot be mapped inside a block**, and the refusal happens before anything is
/// written: the walk would otherwise take the block's 2 MiB frame for a page table.
fn a_page_inside_a_block_is_refused<F: PageFormat>() {
    let pool = Pool::new(8);
    let mut m = pool.mapper::<F>(Half::Low);
    m.map_block(
        virtual_cpu(VIRTUAL_ADDRESS),
        physical(PHYSICAL_ADDRESS),
        PageSize::TwoMebibytes,
        Flags::user_data(),
    )
    .unwrap();
    let used = pool.used();
    assert_eq!(
        m.map(
            virtual_cpu(VIRTUAL_ADDRESS + 5 * PAGE_SIZE),
            physical(0x1000),
            Flags::user_data()
        ),
        Err(Error::AlreadyMapped)
    );
    assert_eq!(pool.used(), used, "the refusal allocated a table");
    assert_eq!(
        m.translate(virtual_cpu(VIRTUAL_ADDRESS + 5 * PAGE_SIZE)),
        Some((
            physical(PHYSICAL_ADDRESS + 5 * PAGE_SIZE),
            Flags::user_data()
        )),
        "the block changed"
    );
    // And a block over a block, and a 2 MiB block under a 1 GiB one.
    assert_eq!(
        m.map_block(
            virtual_cpu(VIRTUAL_ADDRESS),
            physical(PHYSICAL_ADDRESS),
            PageSize::TwoMebibytes,
            Flags::user_data()
        ),
        Err(Error::AlreadyMapped)
    );
    m.map_block(
        virtual_cpu(VIRTUAL_ADDRESS + ONE_GIBIBYTE),
        physical(PHYSICAL_ADDRESS),
        PageSize::OneGibibyte,
        Flags::user_data(),
    )
    .unwrap();
    assert_eq!(
        m.map_block(
            virtual_cpu(VIRTUAL_ADDRESS + ONE_GIBIBYTE + TWO_MEBIBYTES),
            physical(PHYSICAL_ADDRESS),
            PageSize::TwoMebibytes,
            Flags::user_data()
        ),
        Err(Error::AlreadyMapped)
    );
}

#[test]
fn a_page_inside_a_block_is_refused_on_every_format() {
    a_page_inside_a_block_is_refused::<Aarch64>();
    a_page_inside_a_block_is_refused::<Sv39>();
    a_page_inside_a_block_is_refused::<Ia32e>();
}

/// **`unmap` does not take a 4 KiB bite out of a block**, and says why rather than `NotMapped`.
fn unmapping_inside_a_block_is_refused<F: PageFormat>() {
    let pool = Pool::new(8);
    let mut m = pool.mapper::<F>(Half::Low);
    m.map_block(
        virtual_cpu(VIRTUAL_ADDRESS),
        physical(PHYSICAL_ADDRESS),
        PageSize::TwoMebibytes,
        Flags::user_data(),
    )
    .unwrap();
    assert_eq!(
        m.unmap(virtual_cpu(VIRTUAL_ADDRESS)).map(|_| ()),
        Err(Error::InsideBlock)
    );
    assert_eq!(
        m.unmap(virtual_cpu(VIRTUAL_ADDRESS + PAGE_SIZE))
            .map(|_| ()),
        Err(Error::InsideBlock)
    );
    assert!(m.translate(virtual_cpu(VIRTUAL_ADDRESS)).is_some());
}

#[test]
fn unmapping_inside_a_block_is_refused_on_every_format() {
    unmapping_inside_a_block_is_refused::<Aarch64>();
    unmapping_inside_a_block_is_refused::<Sv39>();
    unmapping_inside_a_block_is_refused::<Ia32e>();
}

/// **A block does not replace a table**, even one whose pages have all been unmapped: the table
/// frame would be orphaned, and the mapper does not own frames to free them.
fn a_block_over_a_table_is_refused<F: PageFormat>() {
    let pool = Pool::new(8);
    let mut m = pool.mapper::<F>(Half::Low);
    m.map(
        virtual_cpu(VIRTUAL_ADDRESS + PAGE_SIZE),
        physical(0x1000),
        Flags::user_data(),
    )
    .unwrap();
    let (_, flush) = m.unmap(virtual_cpu(VIRTUAL_ADDRESS + PAGE_SIZE)).unwrap();
    never_installed(flush);
    assert_eq!(
        m.map_block(
            virtual_cpu(VIRTUAL_ADDRESS),
            physical(PHYSICAL_ADDRESS),
            PageSize::TwoMebibytes,
            Flags::user_data()
        ),
        Err(Error::TableInBlockSlot)
    );
}

#[test]
fn a_block_over_a_table_is_refused_on_every_format() {
    a_block_over_a_table_is_refused::<Aarch64>();
    a_block_over_a_table_is_refused::<Sv39>();
    a_block_over_a_table_is_refused::<Ia32e>();
}

#[test]
fn a_misaligned_block_is_refused() {
    let pool = Pool::new(8);
    let mut m = pool.mapper::<Ia32e>(Half::Low);
    assert_eq!(
        m.map_block(
            virtual_cpu(VIRTUAL_ADDRESS + PAGE_SIZE),
            physical(PHYSICAL_ADDRESS),
            PageSize::TwoMebibytes,
            Flags::user_data()
        ),
        Err(Error::VirtualAddressMisaligned)
    );
    assert_eq!(
        m.map_block(
            virtual_cpu(VIRTUAL_ADDRESS),
            physical(PHYSICAL_ADDRESS + TWO_MEBIBYTES),
            PageSize::OneGibibyte,
            Flags::user_data()
        ),
        Err(Error::PhysicalAddressMisaligned)
    );
    assert_eq!(pool.used(), 1, "a refused block allocated a table");
}

/// **VT-d declines blocks** rather than writing a bit its reserved-bit check forbids.
#[test]
fn vtd_declines_blocks() {
    let pool = Pool::new(8);
    let mut m = pool.mapper::<Vtd>(Half::Low);
    assert_eq!(
        m.map_block(
            virtual_cpu(VIRTUAL_ADDRESS),
            physical(PHYSICAL_ADDRESS),
            PageSize::TwoMebibytes,
            Flags::user_data()
        ),
        Err(Error::UnsupportedSize)
    );
    assert_eq!(pool.used(), 1);
    // And a 4 KiB "block" is a page, on every format, this one included.
    m.map_block(
        virtual_cpu(VIRTUAL_ADDRESS),
        physical(PHYSICAL_ADDRESS),
        PageSize::FourKibibytes,
        Flags::user_data(),
    )
    .unwrap();
    assert!(m.translate(virtual_cpu(VIRTUAL_ADDRESS)).is_some());
}

/// **`map_span` maps exactly the pages `map_range` would**, a page head, blocks through the middle
/// and a page tail, and nothing either side of the span. Checked page by page over the whole span
/// against the arithmetic, which is the property the direct map rests on.
fn a_span_maps_exactly_its_pages<F: PageFormat>() {
    // Starts one page below a 2 MiB boundary and ends three pages past the second one after it, so
    // there is a one-page head, two blocks, and a three-page tail.
    let virtual_address = VIRTUAL_ADDRESS + TWO_MEBIBYTES - PAGE_SIZE;
    let physical_address = PHYSICAL_ADDRESS + TWO_MEBIBYTES - PAGE_SIZE;
    let len = PAGE_SIZE + 2 * TWO_MEBIBYTES + 3 * PAGE_SIZE;

    let blocks = Pool::new(16);
    let mut m = blocks.mapper::<F>(Half::Low);
    m.map_span(
        virtual_cpu(virtual_address),
        physical(physical_address),
        len,
        Flags::kernel_read_only_data(),
        PageSize::OneGibibyte,
    )
    .unwrap();
    for off in (0..len).step_by(PAGE_SIZE as usize) {
        assert_eq!(
            m.translate(virtual_cpu(virtual_address + off)),
            Some((
                physical(physical_address + off),
                Flags::kernel_read_only_data()
            )),
            "page at offset {off:#x}"
        );
    }
    assert_eq!(
        m.translate(virtual_cpu(virtual_address - PAGE_SIZE)),
        None,
        "mapped below the span"
    );
    assert_eq!(
        m.translate(virtual_cpu(virtual_address + len)),
        None,
        "mapped above the span"
    );
    // The head is a page, so `unmap` takes it; the first block starts one page later, so `unmap`
    // refuses there. That is the leaf sizes checked directly rather than through `translate`.
    assert_eq!(
        m.unmap(virtual_cpu(virtual_address + PAGE_SIZE))
            .map(|_| ()),
        Err(Error::InsideBlock)
    );
    let (_, flush) = m.unmap(virtual_cpu(virtual_address)).unwrap();
    never_installed(flush);

    // The same span in pages alone costs strictly more tables: the two blocks' worth of bottom
    // tables that blocks do not need.
    let pages = Pool::new(16);
    let mut p = pages.mapper::<F>(Half::Low);
    p.map_span(
        virtual_cpu(virtual_address),
        physical(physical_address),
        len,
        Flags::kernel_read_only_data(),
        PageSize::FourKibibytes,
    )
    .unwrap();
    assert!(
        pages.used() > blocks.used(),
        "pages {} blocks {}",
        pages.used(),
        blocks.used()
    );
}

#[test]
fn a_span_maps_exactly_its_pages_on_every_format() {
    a_span_maps_exactly_its_pages::<Aarch64>();
    a_span_maps_exactly_its_pages::<Sv39>();
    a_span_maps_exactly_its_pages::<Ia32e>();
}

/// **A block needs both addresses aligned, not either.** When the virtual and physical addresses
/// sit at different offsets within a 2 MiB region, no leaf in the span can be a block, however
/// long it is: a 2 MiB leaf at a misaligned `virtual_address` faults, and at a misaligned `physical_address` the hardware
/// (or the format's mask) maps a different 2 MiB than the one granted. A span with the two at
/// the same offset cannot tell `map_span` computing either address at the wrong offset.
fn skewed_spans_are_mapped_in_pages<F: PageFormat>() {
    for (virtual_address, physical_address) in [
        (VIRTUAL_ADDRESS + PAGE_SIZE, PHYSICAL_ADDRESS),
        (VIRTUAL_ADDRESS, PHYSICAL_ADDRESS + PAGE_SIZE),
    ] {
        let len = 2 * TWO_MEBIBYTES;
        let pool = Pool::new(16);
        let mut m = pool.mapper::<F>(Half::Low);
        m.map_span(
            virtual_cpu(virtual_address),
            physical(physical_address),
            len,
            Flags::kernel_data(),
            PageSize::OneGibibyte,
        )
        .unwrap();
        for off in (0..len).step_by(PAGE_SIZE as usize) {
            assert_eq!(
                m.translate(virtual_cpu(virtual_address + off)),
                Some((physical(physical_address + off), Flags::kernel_data())),
                "virtual_address {virtual_address:#x} physical_address {physical_address:#x} offset {off:#x}"
            );
        }
        // A page, not a block, at the one place a block could have started on either side.
        for off in [0, TWO_MEBIBYTES - PAGE_SIZE] {
            let (_, flush) = m.unmap(virtual_cpu(virtual_address + off)).unwrap();
            never_installed(flush);
        }
    }
}

#[test]
fn skewed_spans_are_mapped_in_pages_on_every_format() {
    skewed_spans_are_mapped_in_pages::<Aarch64>();
    skewed_spans_are_mapped_in_pages::<Sv39>();
    skewed_spans_are_mapped_in_pages::<Ia32e>();
}

/// **`largest` is a ceiling the span honors**: a 1 GiB-aligned gigabyte mapped with a 2 MiB
/// ceiling is 512 blocks under one table, not one 1 GiB leaf. This is the path an x86 without
/// `Page1GB` takes.
#[test]
fn the_largest_size_is_a_ceiling() {
    let two = Pool::new(8);
    let mut m = two.mapper::<Ia32e>(Half::Low);
    m.map_span(
        virtual_cpu(VIRTUAL_ADDRESS),
        physical(PHYSICAL_ADDRESS),
        ONE_GIBIBYTE,
        Flags::kernel_data(),
        PageSize::TwoMebibytes,
    )
    .unwrap();
    // Root, PDPT, one PD holding 512 blocks.
    assert_eq!(two.used(), 3);
    assert_eq!(
        m.translate(virtual_cpu(VIRTUAL_ADDRESS + ONE_GIBIBYTE - 1)),
        Some((
            physical(PHYSICAL_ADDRESS + ONE_GIBIBYTE - 1),
            Flags::kernel_data()
        ))
    );

    let one = Pool::new(8);
    let mut g = one.mapper::<Ia32e>(Half::Low);
    g.map_span(
        virtual_cpu(VIRTUAL_ADDRESS),
        physical(PHYSICAL_ADDRESS),
        ONE_GIBIBYTE,
        Flags::kernel_data(),
        PageSize::OneGibibyte,
    )
    .unwrap();
    // Root and a PDPT holding the one leaf.
    assert_eq!(one.used(), 2);
}

#[test]
fn a_span_that_is_not_whole_pages_is_refused() {
    let pool = Pool::new(8);
    let mut m = pool.mapper::<Sv39>(Half::Low);
    assert_eq!(
        m.map_span(
            virtual_cpu(VIRTUAL_ADDRESS),
            physical(PHYSICAL_ADDRESS),
            PAGE_SIZE + 1,
            Flags::kernel_data(),
            PageSize::TwoMebibytes
        ),
        Err(Error::SpanLengthMisaligned)
    );
}

/// **The IOMMU formats have no high half**: `SPLIT_SHIFT` is 48 and `LOW_HALF_MAPPING_END` is
/// `1 << 48`, `is_in_half` admits only addresses below that ceiling in the low half, and a high
/// mapper refuses a low address with `WrongHalf` and the ceiling itself with `NotCanonical`.
fn iommu_formats_have_no_high_half<F: PageFormat>() {
    assert_eq!(F::SPLIT_SHIFT, 48);
    assert_eq!(F::LOW_HALF_MAPPING_END, 1 << 48);
    assert!(F::is_in_half(Half::Low, (1 << 48) - PAGE_SIZE));
    assert!(!F::is_in_half(Half::Low, 1 << 48));
    assert!(!F::is_in_half(Half::High, 0));
    assert!(!F::is_in_half(Half::High, 1 << 48));

    let pool = Pool::new(8);
    let mut low = pool.mapper::<F>(Half::Low);
    low.map(
        virtual_cpu(1 << 47),
        physical(PHYSICAL_ADDRESS),
        Flags::user_data(),
    )
    .unwrap();
    assert!(low.translate(virtual_cpu(1 << 47)).is_some());
    assert_eq!(
        low.map(
            virtual_cpu(1 << 48),
            physical(PHYSICAL_ADDRESS),
            Flags::user_data()
        ),
        Err(Error::NotCanonical)
    );

    let pool = Pool::new(8);
    let mut high = pool.mapper::<F>(Half::High);
    assert_eq!(
        high.map(
            virtual_cpu(VIRTUAL_ADDRESS),
            physical(PHYSICAL_ADDRESS),
            Flags::user_data()
        ),
        Err(Error::WrongHalf)
    );
    assert_eq!(
        high.map(
            virtual_cpu(1 << 48),
            physical(PHYSICAL_ADDRESS),
            Flags::user_data()
        ),
        Err(Error::NotCanonical)
    );
}

#[test]
fn iommu_formats_have_no_high_half_on_vtd_and_amd_vi() {
    iommu_formats_have_no_high_half::<Vtd>();
    iommu_formats_have_no_high_half::<AmdVi>();
}

/// **`Ia32e` never maps the top page of the user half, as a page or inside a block**, and the
/// page below it maps. A ring-3 instruction in that page could end at the canonical edge, and a
/// return to the address after it would fault in ring 0 (`PageFormat::LOW_HALF_MAPPING_END`).
/// aarch64 keeps no such page and maps its last one, so the refusal is `Ia32e`'s alone.
///
/// Falsification: replayable `host-test-falsifications/blocks.the_top_user_page_is_never_mapped_on_ia32e.patch`
#[test]
fn the_top_user_page_is_never_mapped_on_ia32e() {
    let top = (1u64 << 47) - PAGE_SIZE;
    let pool = Pool::new(16);
    let mut m = pool.mapper::<Ia32e>(Half::Low);
    assert_eq!(
        m.map(
            virtual_cpu(top),
            physical(PHYSICAL_ADDRESS),
            Flags::user_data()
        ),
        Err(Error::ReservedPage),
        "the top page of the x86_64 user half was mapped",
    );
    assert_eq!(
        m.map_block(
            virtual_cpu((1 << 47) - TWO_MEBIBYTES),
            physical(PHYSICAL_ADDRESS),
            PageSize::TwoMebibytes,
            Flags::user_data()
        ),
        Err(Error::ReservedPage),
        "a block reaching the top page of the x86_64 user half was mapped",
    );
    assert_eq!(
        m.map_block(
            virtual_cpu((1 << 47) - ONE_GIBIBYTE),
            physical(PHYSICAL_ADDRESS),
            PageSize::OneGibibyte,
            Flags::user_data()
        ),
        Err(Error::ReservedPage),
    );
    assert_eq!(
        m.map(
            virtual_cpu(top - PAGE_SIZE),
            physical(PHYSICAL_ADDRESS),
            Flags::user_data()
        ),
        Ok(()),
        "the page below the top one is an ordinary user page",
    );
    drop(m);

    let pool = Pool::new(16);
    let mut m = pool.mapper::<Aarch64>(Half::Low);
    assert_eq!(
        m.map(
            virtual_cpu((1 << 48) - PAGE_SIZE),
            physical(PHYSICAL_ADDRESS),
            Flags::user_data()
        ),
        Ok(()),
    );
    drop(m);

    // A block that ends exactly at the end of the mappable half is inside it, so the bound is
    // exclusive of the end and not of the block's last byte.
    let pool = Pool::new(16);
    let mut m = pool.mapper::<Aarch64>(Half::Low);
    assert_eq!(
        m.map_block(
            virtual_cpu((1 << 48) - TWO_MEBIBYTES),
            physical(PHYSICAL_ADDRESS),
            PageSize::TwoMebibytes,
            Flags::user_data()
        ),
        Ok(()),
        "a block ending exactly at the top of the aarch64 user half is an ordinary user block",
    );
}
