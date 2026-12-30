//! Build real aarch64 page tables, in real memory, on the host.
//!
//! The trick: a `Box<PageTable>` is 4 KiB-aligned (the type says so) and has a real
//! address. So we hand those addresses to the mapper as "physical" frames, and
//! `physical_to_pointer` hands back the table's own pointer at that address. **The pointer
//! arithmetic is bit-for-bit what the kernel does.** We are testing the actual code path, not a model of it.
//!
//! Runs in milliseconds. No emulator, no hardware, no MMU.

use std::cell::{Cell, RefCell};
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use memory_address_kinds::{PhysicalMemoryAddress, VirtualCpuAddress, VirtualDeviceAddress};
use page_tables::{
    Aarch64, AmdVi, DirectMemoryAccessRegion, Error, Flags, Half, Ia32e, Mapper, NextMapped,
    PAGE_SIZE, PageFormat, PageSize, PageTable, Sv39, Sv39Mae, TranslationLookasideBufferFlush,
    Vtd, Walk, WalkEnd, WalkStep,
};

const fn virtual_cpu(value: u64) -> VirtualCpuAddress {
    VirtualCpuAddress::new(value)
}

const fn physical(value: u64) -> PhysicalMemoryAddress {
    PhysicalMemoryAddress::new(value)
}

/// **Discharge `flush` without invalidating**, and the one place this file argues
/// [`TranslationLookasideBufferFlush::assume_no_stale_entry`]'s contract. Every table here lives on the host heap and is
/// never installed in a TTBR, `satp` or CR3, so no hardware has walked it and no TLB can hold an
/// entry for it.
fn never_installed(flush: TranslationLookasideBufferFlush) {
    // SAFETY: see this function's doc; a host test's tables are never walked by hardware.
    unsafe { flush.assume_no_stale_entry() }
}

/// The pretend frame allocator. **The mapper borrows it**, so the borrow checker, not a guard a
/// test has to remember to bind, keeps the tables alive until the mapper is gone and frees them
/// afterwards (the shape of `tests/blocks.rs` and `src/domain.rs`'s fixture). The tables outlive
/// the mapper, which is the ownership shape the real kernel has too: the mapper borrows tables, the
/// frame allocator owns them.
struct Pool {
    /// Every table this pool owns, root included, for freeing and for `pointer`.
    tables: RefCell<Vec<*mut PageTable>>,
    /// How many more tables `fresh` hands out before it answers `None`.
    budget: Cell<usize>,
}

impl Pool {
    fn new(budget: usize) -> Self {
        Pool {
            tables: RefCell::new(Vec::new()),
            budget: Cell::new(budget),
        }
    }

    /// A zeroed table outside the budget, for a root or a frame a test hands the mapper itself.
    /// Its "physical" address is its host address.
    fn table(&self) -> PhysicalMemoryAddress {
        let p = Box::into_raw(Box::new(PageTable::new()));
        self.tables.borrow_mut().push(p);
        physical(p.addr() as u64)
    }

    /// The next table under the budget, or `None` once it is spent.
    fn fresh(&self) -> Option<PhysicalMemoryAddress> {
        if self.budget.get() == 0 {
            return None;
        }
        self.budget.set(self.budget.get() - 1);
        Some(self.table())
    }

    /// How many tables `fresh` still hands out.
    fn remaining(&self) -> usize {
        self.budget.get()
    }

    /// The table this pool owns at `physical_address`, as the pointer `Box::into_raw` returned, so
    /// the mapper writes through a pointer that keeps its provenance and Miri has no
    /// integer-to-pointer cast to warn about. Panics on any other address: a walk that followed a
    /// pointer nothing allocated is a loud test bug, not a segfault.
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

    /// A mapper over a fresh root that takes its tables from `allocate`.
    fn mapper_over<A: FnMut() -> Option<PhysicalMemoryAddress>>(
        &self,
        half: Half,
        allocate: A,
    ) -> Mapper<A, impl Fn(PhysicalMemoryAddress) -> *mut PageTable + '_, Fmt> {
        let root = self.table();
        // SAFETY: `root` is a fresh, zeroed, 4 KiB-aligned table of this pool, and `pointer`
        // returns the pool's own pointer to every table it holds, which is correct because these
        // "physical" addresses ARE host addresses. The pool outlives the mapper by the borrow.
        unsafe {
            Mapper::new(root, half, allocate, |physical_address| {
                self.pointer(physical_address)
            })
        }
    }

    /// A mapper over a fresh root in `half` that takes its tables from the budget.
    #[allow(clippy::type_complexity)] // two opaque closures and a format; no `type` alias without TAIT
    fn mapper(
        &self,
        half: Half,
    ) -> Mapper<
        impl FnMut() -> Option<PhysicalMemoryAddress> + '_,
        impl Fn(PhysicalMemoryAddress) -> *mut PageTable + '_,
        Fmt,
    > {
        self.mapper_over(half, move || self.fresh())
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        for p in self.tables.borrow_mut().drain(..) {
            // SAFETY: each `p` came from `Box::into_raw` in `table`, registered exactly once.
            unsafe { drop(Box::from_raw(p)) };
        }
    }
}

/// This host test suite drives the aarch64 format specifically (the format-neutral `Mapper`
/// behavior is identical for Sv39; the aarch64 encoding is what these older tests pin). The Sv39
/// format's own arithmetic and round-trips are proved in `page_tables::sv39`.
type Fmt = Aarch64;

/// The `index` free function moved onto the format; alias it so the arithmetic tests read unchanged.
fn index(virtual_address: u64, level: usize) -> usize {
    Fmt::index(virtual_address, level)
}

/// Each level takes a 9-bit slice. L0 = 47:39, L1 = 38:30, L2 = 29:21, L3 = 20:12.
#[test]
fn index_slices_the_virtual_address_correctly() {
    let virtual_address = (1u64 << 39) | (2 << 30) | (3 << 21) | (4 << 12) | 0xabc;

    assert_eq!(index(virtual_address, 0), 1);
    assert_eq!(index(virtual_address, 1), 2);
    assert_eq!(index(virtual_address, 2), 3);
    assert_eq!(index(virtual_address, 3), 4);
}

/// 9 bits. Anything above bit 47 belongs to the sign-extension, not to L0.
#[test]
fn index_wraps_at_512() {
    assert_eq!(index(0x1ff << 39, 0), 511);
    assert_eq!(index(0xfff << 12, 3), 511);
}

#[test]
fn map_then_translate_round_trips() {
    let pool = Pool::new(16);
    let mut m = pool.mapper(Half::Low);

    m.map(
        virtual_cpu(0x4008_0000),
        physical(0x4008_0000),
        Flags::kernel_code(),
    )
    .unwrap();

    let (physical_address, flags) = m
        .translate(virtual_cpu(0x4008_0000))
        .expect("should be mapped");
    assert_eq!(physical_address.get(), 0x4008_0000);
    assert_eq!(flags, Flags::kernel_code());
}

#[test]
fn translate_carries_the_offset_within_the_page() {
    let pool = Pool::new(16);
    let mut m = pool.mapper(Half::Low);

    m.map(
        virtual_cpu(0x1000),
        physical(0x4000_0000),
        Flags::kernel_data(),
    )
    .unwrap();

    // The low 12 bits never go through translation. They are the offset.
    let (physical_address, _) = m.translate(virtual_cpu(0x1abc)).unwrap();
    assert_eq!(physical_address.get(), 0x4000_0abc);
}

#[test]
fn unmapped_virtual_addresses_translate_to_nothing() {
    let pool = Pool::new(16);
    let mut m = pool.mapper(Half::Low);
    m.map(
        virtual_cpu(0x1000),
        physical(0x4000_0000),
        Flags::kernel_data(),
    )
    .unwrap();

    assert_eq!(m.translate(virtual_cpu(0x2000)), None);
    assert_eq!(m.translate(virtual_cpu(0xffff_0000_0000_0000)), None);
}

/// The entire point of the exercise: a virtual address need not be its physical one.
#[test]
fn a_virtual_address_can_differ_from_its_physical_one() {
    let pool = Pool::new(16);
    let mut m = pool.mapper(Half::Low);

    m.map(
        virtual_cpu(0x1000),
        physical(0x4008_0000),
        Flags::kernel_code(),
    )
    .unwrap();

    assert_eq!(
        m.translate(virtual_cpu(0x1000)).unwrap().0.get(),
        0x4008_0000
    );
    assert_eq!(
        m.translate(virtual_cpu(0x4008_0000)),
        None,
        "the physical address itself is not mapped; only the VA we chose is"
    );
}

// --- the halves: the thing a failing test taught us ---

#[test]
// "TABLE" is shouted on purpose: bits 63:48 choose which table, not an index within one.
#[allow(non_snake_case)]
fn the_top_16_bits_are_not_translated_they_choose_the_TABLE() {
    // This is the crux of how a higher-half kernel works, and it is not what you'd guess.
    //
    // Bits 63:48 are NOT part of any index. `index()` reads bits 47:12 and nothing else. So
    // within a single table, these two addresses are THE SAME ENTRY:
    let high = 0xffff_0000_4008_0000u64;
    let low = 0x0000_0000_4008_0000u64;

    for level in 0..4 {
        assert_eq!(
            index(high, level),
            index(low, level),
            "level {level} indices differ, but they must not"
        );
    }

    // Which means the kernel does not live in the high half because high addresses index
    // somewhere else. It lives there because TTBR1 IS A DIFFERENT SET OF TABLES, and the
    // hardware picks between TTBR0 and TTBR1 using exactly those untranslated top bits.
    assert!(Fmt::is_in_half(Half::High, high));
    assert!(Fmt::is_in_half(Half::Low, low));
    assert!(!Fmt::is_in_half(Half::Low, high));
    assert!(!Fmt::is_in_half(Half::High, low));
}

/// Without this check, mapping a kernel address into the userspace tables silently
/// builds a mapping the CPU will never consult, because it would pick `TTBR1` for that
/// address and never look at this table at all. You would then chase the ghost for
/// hours.
#[test]
fn mapping_into_the_wrong_half_is_refused() {
    let pool = Pool::new(16);

    let mut low = pool.mapper(Half::Low);
    assert_eq!(
        low.map(
            virtual_cpu(0xffff_0000_0000_0000),
            physical(0x1000),
            Flags::kernel_data()
        ),
        Err(Error::WrongHalf)
    );

    let mut high = pool.mapper(Half::High);
    assert_eq!(
        high.map(virtual_cpu(0x1000), physical(0x1000), Flags::kernel_data()),
        Err(Error::WrongHalf)
    );
}

/// Top bits neither all-zero nor all-one. There is no memory there and there never can
/// be: the hardware faults before it consults any table.
#[test]
fn non_canonical_virtual_addresses_belong_to_neither_half() {
    let junk = 0x0001_0000_0000_0000u64;
    assert!(!Fmt::is_in_half(Half::Low, junk));
    assert!(!Fmt::is_in_half(Half::High, junk));
}

#[test]
fn the_high_half_maps_normally_once_you_are_in_it() {
    let pool = Pool::new(16);
    let mut m = pool.mapper(Half::High);

    let virtual_address = 0xffff_0000_4008_0000;
    m.map(
        virtual_cpu(virtual_address),
        physical(0x4008_0000),
        Flags::kernel_code(),
    )
    .unwrap();

    assert_eq!(
        m.translate(virtual_cpu(virtual_address)).unwrap().0.get(),
        0x4008_0000
    );
}

/// Two pages in the same 2 MiB region differ only in their L3 index, so the walk should
/// create L1/L2/L3 once and reuse them. If it doesn't, we burn a frame per page and run
/// out of memory mapping a kernel.
#[test]
fn nearby_pages_share_their_intermediate_tables() {
    let pool = Pool::new(3); // exactly enough for ONE chain of L1+L2+L3
    let mut m = pool.mapper(Half::Low);

    m.map(
        virtual_cpu(0x4000_0000),
        physical(0x4000_0000),
        Flags::kernel_data(),
    )
    .unwrap();
    assert_eq!(pool.remaining(), 0, "first mapping should consume L1+L2+L3");

    // The next page needs no new tables at all.
    m.map(
        virtual_cpu(0x4000_1000),
        physical(0x4000_1000),
        Flags::kernel_data(),
    )
    .expect("should reuse the existing tables");
    assert_eq!(pool.remaining(), 0);
}

#[test]
fn running_out_of_page_frames_is_an_error_not_a_panic() {
    let pool = Pool::new(0);
    let mut m = pool.mapper(Half::Low);

    assert_eq!(
        m.map(virtual_cpu(0x1000), physical(0x1000), Flags::kernel_data()),
        Err(Error::OutOfPageFrames)
    );
}

#[test]
fn misaligned_virtual_addresses_are_rejected() {
    let pool = Pool::new(16);
    let mut m = pool.mapper(Half::Low);

    assert_eq!(
        m.map(virtual_cpu(0x1001), physical(0x1000), Flags::kernel_data()),
        Err(Error::VirtualAddressMisaligned)
    );
    assert_eq!(
        m.map(virtual_cpu(0x1000), physical(0x1001), Flags::kernel_data()),
        Err(Error::PhysicalAddressMisaligned)
    );
}

/// **A non-canonical virtual address belongs to neither half**: `map`, `unmap` and `walk` refuse
/// it as such before reading a table, and `walk` reports no steps.
#[test]
fn a_non_canonical_virtual_address_is_refused_as_such() {
    let pool = Pool::new(16);
    let mut m = pool.mapper(Half::Low);
    let junk = virtual_cpu(0x0001_0000_0000_0000);
    assert_eq!(
        m.map(junk, physical(0x1000), Flags::kernel_data()),
        Err(Error::NotCanonical)
    );
    assert_eq!(m.unmap(junk).map(|_| ()), Err(Error::NotCanonical));
    let walk = m.walk(junk, |_| true);
    assert_eq!(walk.end(), WalkEnd::NotCanonical);
    assert!(walk.steps().is_empty());
}

/// Silently overwriting is how you lose a page and never find out: the old physical
/// frame is still marked used by the allocator, and nothing references it any more.
#[test]
fn mapping_over_an_existing_mapping_is_an_error() {
    let pool = Pool::new(16);
    let mut m = pool.mapper(Half::Low);

    m.map(
        virtual_cpu(0x1000),
        physical(0x4000_0000),
        Flags::kernel_data(),
    )
    .unwrap();
    assert_eq!(
        m.map(
            virtual_cpu(0x1000),
            physical(0x5000_0000),
            Flags::kernel_data()
        ),
        Err(Error::AlreadyMapped)
    );
}

#[test]
fn map_range_maps_every_page() {
    let pool = Pool::new(16);
    let mut m = pool.mapper(Half::Low);

    m.map_range(
        virtual_cpu(0x4000_0000),
        physical(0x8000_0000),
        4,
        Flags::kernel_data(),
    )
    .unwrap();

    for i in 0..4u64 {
        let (physical_address, _) = m
            .translate(virtual_cpu(0x4000_0000 + i * PAGE_SIZE))
            .unwrap();
        assert_eq!(physical_address.get(), 0x8000_0000 + i * PAGE_SIZE);
    }
    assert_eq!(m.translate(virtual_cpu(0x4000_0000 + 4 * PAGE_SIZE)), None);
}

// --- the portable access-flag behavior (the aarch64 bit encodings, AF and the MAIR slot, are
// pinned by unit tests in page_tables::aarch64 where those constants are in scope) ---

/// W^X. A page that is both writable and executable is how a buffer overflow becomes
/// code execution. There is deliberately no constructor that produces one, and this
/// test exists so that adding one is a build failure rather than a security hole.
#[test]
fn nothing_is_both_writable_and_executable() {
    for flags in [
        Flags::kernel_code(),
        Flags::kernel_read_only_data(),
        Flags::kernel_data(),
        Flags::device(),
        Flags::user_code(),
        Flags::user_data(),
    ] {
        let executable = flags.is_kernel_executable() || flags.is_user_executable();
        assert!(
            !(flags.is_writable() && executable),
            "{flags:?} is writable AND executable"
        );
    }
}

#[test]
fn kernel_code_is_executable_by_the_kernel_and_nobody_else() {
    let f = Flags::kernel_code();
    assert!(f.is_kernel_executable());
    assert!(!f.is_user_executable());
    assert!(!f.is_writable());
    assert!(!f.is_user_accessible());
}

/// `PXN` is not paranoia. Without it, a bug that jumps the kernel into a user page
/// executes user-controlled instructions at EL1. Total compromise, and the defense is
/// one bit.
#[test]
fn user_code_is_never_executable_by_the_kernel() {
    let f = Flags::user_code();
    assert!(f.is_user_executable());
    assert!(!f.is_kernel_executable(), "PXN is not set on user code");
    assert!(f.is_user_accessible());
}

/// Mapping MMIO as *normal* memory lets the CPU cache it, reorder writes to it, merge
/// two writes into one, and speculatively read it. Every one of those is catastrophic
/// for a device, because reading a `FIFO` register has a side effect.
#[test]
fn device_memory_is_typed_as_device_and_is_never_executable() {
    let f = Flags::device();

    assert!(f.is_device(), "MMIO is not typed as device memory");
    assert!(!f.is_kernel_executable());
    assert!(!f.is_user_executable());
    assert!(f.is_writable(), "we do need to write to the UART");
}

// --- unmap, and the TLB obligation you cannot forget ---

#[test]
fn unmap_removes_the_mapping_and_returns_the_page_frame() {
    let pool = Pool::new(16);
    let mut m = pool.mapper(Half::Low);

    m.map(
        virtual_cpu(0x1000),
        physical(0x4000_0000),
        Flags::kernel_data(),
    )
    .unwrap();
    assert!(m.translate(virtual_cpu(0x1000)).is_some());

    let (physical_address, flush) = m.unmap(virtual_cpu(0x1000)).unwrap();

    // The frame comes BACK, it isn't dropped. The mapper doesn't own it: the caller took it
    // from the frame allocator and the caller must give it back. Silently dropping it would
    // leak a page per unmap, which at process teardown is a leak per page of every process
    // that ever exits.
    assert_eq!(physical_address.get(), 0x4000_0000);
    assert_eq!(
        m.translate(virtual_cpu(0x1000)),
        None,
        "the mapping survived unmap"
    );

    never_installed(flush);
}

#[test]
fn the_tlb_obligation_names_the_virtual_address_it_is_about() {
    let pool = Pool::new(16);
    let mut m = pool.mapper(Half::Low);

    m.map(
        virtual_cpu(0x8000),
        physical(0x4000_0000),
        Flags::kernel_data(),
    )
    .unwrap();
    let (_, flush) = m.unmap(virtual_cpu(0x8000)).unwrap();

    assert_eq!(flush.address(), virtual_cpu(0x8000));

    // And `flush()` hands the address to whatever the architecture wants to do with it. The
    // page_tables crate stays pure: it emits no instructions.
    let mut invalidated = None;
    flush.flush(|virtual_address| invalidated = Some(virtual_address));
    assert_eq!(invalidated, Some(virtual_cpu(0x8000)));
}

/// **A device's mapper takes and answers device addresses**: over Sv39 tables, which the RISC-V
/// IOMMU walks, a page is listed at the address it was mapped at, and the flush its `unmap`
/// returns names that same [`VirtualDeviceAddress`].
#[test]
fn a_device_mapper_answers_in_virtual_device_addresses() {
    let pool = Pool::new(16);
    let root = pool.table();
    // SAFETY: as in `Pool::mapper_over`.
    let mut m: Mapper<_, _, Sv39, VirtualDeviceAddress> = unsafe {
        Mapper::new(
            root,
            Half::Low,
            || pool.fresh(),
            |physical_address| pool.pointer(physical_address),
        )
    };
    let virtual_address = VirtualDeviceAddress::new(0x40_0000);
    m.map(virtual_address, physical(0x4000_0000), Flags::user_data())
        .unwrap();

    assert_eq!(
        m.next_mapped(VirtualDeviceAddress::new(0), 512),
        Ok(NextMapped::Page {
            virtual_address,
            flags: Flags::user_data()
        })
    );
    let (_, flush) = m.unmap(virtual_address).unwrap();
    assert_eq!(flush.address(), virtual_address);
    flush.flush(|_| {});
    assert_eq!(m.translate(virtual_address), None);
}

#[test]
fn unmapping_nothing_is_an_error_not_a_silent_success() {
    let pool = Pool::new(16);
    let mut m = pool.mapper(Half::Low);

    match m.unmap(virtual_cpu(0x1000)) {
        Err(Error::NotMapped) => {}
        other => panic!("expected NotMapped, got {other:?}"),
    }
}

/// On aarch64, changing a valid descriptor directly into a different valid descriptor is
/// architecturally unsafe: it can raise a TLB conflict abort, and the hardware is permitted
/// to do essentially anything.
///
/// `AlreadyMapped` is what forces the legal sequence. You CANNOT overwrite; you must unmap
/// (which hands you a `TranslationLookasideBufferFlush` you cannot ignore) and then map. The API cannot be used
/// incorrectly, rather than merely documenting the rule and hoping.
#[test]
fn changing_a_mapping_is_forced_through_break_before_make() {
    let pool = Pool::new(16);
    let mut m = pool.mapper(Half::Low);

    m.map(
        virtual_cpu(0x1000),
        physical(0x4000_0000),
        Flags::kernel_data(),
    )
    .unwrap();

    // The illegal move is refused.
    assert_eq!(
        m.map(
            virtual_cpu(0x1000),
            physical(0x5000_0000),
            Flags::kernel_data()
        ),
        Err(Error::AlreadyMapped),
    );

    // The legal one: BREAK...
    let (old, flush) = m.unmap(virtual_cpu(0x1000)).unwrap();
    assert_eq!(old.get(), 0x4000_0000);

    // ...invalidate...
    never_installed(flush);

    // ...then MAKE.
    m.map(
        virtual_cpu(0x1000),
        physical(0x5000_0000),
        Flags::kernel_data(),
    )
    .unwrap();
    assert_eq!(
        m.translate(virtual_cpu(0x1000)).unwrap().0.get(),
        0x5000_0000
    );
}

/// unmap only clears the leaf. The L1/L2/L3 tables stay, so re-mapping into the same region
/// costs no new frames.
///
/// The flip side: tearing down a whole address space by `unmap` would leak these tables. The
/// kernel never does that; it frees the recorded frame set wholesale.
#[test]
fn unmap_then_map_reuses_the_intermediate_tables() {
    let pool = Pool::new(3); // exactly one chain of L1+L2+L3
    let mut m = pool.mapper(Half::Low);

    m.map(
        virtual_cpu(0x1000),
        physical(0x4000_0000),
        Flags::kernel_data(),
    )
    .unwrap();
    assert_eq!(pool.remaining(), 0);

    let (_, flush) = m.unmap(virtual_cpu(0x1000)).unwrap();
    never_installed(flush);

    // No frames left in the budget, and this still works: the tables were kept.
    m.map(
        virtual_cpu(0x1000),
        physical(0x5000_0000),
        Flags::kernel_data(),
    )
    .expect("intermediate tables were thrown away");
}

/// `#[must_use]` catches `m.unmap(virtual_address);` as a bare statement. It does NOT catch
/// `let (physical_address, _) = m.unmap(virtual_address)?;`, which is exactly the shape the mistake takes in real
/// code. Rust has no linear types, so the only way to make "you must consume this"
/// enforceable is to make NOT consuming it fail loudly.
#[test]
#[should_panic(expected = "TLB was never invalidated")]
fn dropping_the_tlb_obligation_is_fatal() {
    let pool = Pool::new(16);
    let mut m = pool.mapper(Half::Low);
    m.map(
        virtual_cpu(0x1000),
        physical(0x4000_0000),
        Flags::kernel_data(),
    )
    .unwrap();

    let (_physical_address, _flush) = m.unmap(virtual_cpu(0x1000)).unwrap();
    // _flush drops here, un-discharged. Boom.
}

/// **Cutting a table takes its whole span out of the walk, and nothing beside it.** The kernel
/// cuts a table whose page is about to be handed back (`revoke::revoke_region`); this pins what
/// the cut does to the walk.
///
/// The second chain's L2 is cut. Both pages under it stop translating, the page under the first
/// chain's L2 keeps translating, the span reported is the 1 GiB that L2 covered, and a table below
/// the cut one is no longer reachable to cut. A later map rebuilds the walk from fresh tables
/// rather than descending into the cut one, which is the property the kernel needs: after the cut,
/// no store goes into a page that has been given back.
#[test]
fn unlinking_a_table_cuts_its_whole_span_and_nothing_else() {
    let pool = Pool::new(16);
    let taken = RefCell::new(Vec::new());
    let mut m = pool.mapper_over(Half::Low, || {
        let t = pool.fresh()?;
        taken.borrow_mut().push(t);
        Some(t)
    });

    const ONE_GIBIBYTE: u64 = 1 << 30;
    m.map(
        virtual_cpu(0x1000),
        physical(0x4000_0000),
        Flags::user_data(),
    )
    .unwrap();
    let first_chain = taken.borrow().len();
    m.map(
        virtual_cpu(2 * ONE_GIBIBYTE),
        physical(0x4000_1000),
        Flags::user_data(),
    )
    .unwrap();
    m.map(
        virtual_cpu(2 * ONE_GIBIBYTE + 0x1000),
        physical(0x4000_2000),
        Flags::user_data(),
    )
    .unwrap();
    // The second map reused L1 and took a fresh L2 and L3.
    let (l2, l3) = {
        let t = taken.borrow();
        assert_eq!(t.len(), first_chain + 2, "the second chain should share L1");
        (t[first_chain], t[first_chain + 1])
    };

    let (base, span, flush) = m
        .unlink_table(virtual_cpu(2 * ONE_GIBIBYTE + 0x1000), l2)
        .expect("the walk to that page passes through its L2");
    never_installed(flush);
    assert_eq!((base, span), (virtual_cpu(2 * ONE_GIBIBYTE), ONE_GIBIBYTE));

    assert!(m.translate(virtual_cpu(2 * ONE_GIBIBYTE)).is_none());
    assert!(
        m.translate(virtual_cpu(2 * ONE_GIBIBYTE + 0x1000))
            .is_none()
    );
    assert_eq!(
        m.translate(virtual_cpu(0x1000))
            .map(|(physical_address, _)| physical_address),
        Some(physical(0x4000_0000))
    );
    assert!(
        m.unlink_table(virtual_cpu(2 * ONE_GIBIBYTE), l3).is_none(),
        "a table below the cut is no longer on any walk"
    );
    assert!(
        m.unlink_table(virtual_cpu(2 * ONE_GIBIBYTE), l2).is_none(),
        "a table is cut once; the second ask finds nothing"
    );

    let before = taken.borrow().len();
    m.map(
        virtual_cpu(2 * ONE_GIBIBYTE),
        physical(0x4000_3000),
        Flags::user_data(),
    )
    .unwrap();
    assert_eq!(
        taken.borrow().len(),
        before + 2,
        "a map after the cut must build fresh tables, not write into the cut one"
    );
}

/// **A walk of a mapped address reads one entry per level and ends at a present leaf**, and its
/// steps name the tables `translate` would have descended: the root first, each next table the
/// previous entry's address. The leaf entry decodes to the frame that was mapped.
#[test]
fn a_walk_of_a_mapped_virtual_address_reports_every_level_down_to_the_leaf() {
    let pool = Pool::new(16);
    let mut m = pool.mapper(Half::Low);
    m.map(
        virtual_cpu(0x40_2000),
        physical(0x4000_0000),
        Flags::user_data(),
    )
    .unwrap();

    let walk = m.walk(virtual_cpu(0x40_2000), |_| true);
    let steps = walk.steps();
    assert_eq!(walk.end(), WalkEnd::Mapped);
    assert_eq!(steps.len(), Fmt::LEVELS);
    assert_eq!(steps[0].table(), m.root());
    for (level, pair) in steps.windows(2).enumerate() {
        assert_eq!(
            pair[1].table(),
            Fmt::entry_physical_address(pair[0].entry()),
            "level {level}"
        );
    }
    for (level, step) in steps.iter().enumerate() {
        assert_eq!(step.index(), index(0x40_2000, level));
    }
    assert_eq!(
        Fmt::entry_physical_address(steps[Fmt::LEVELS - 1].entry()).get(),
        0x4000_0000
    );
}

/// **A cleared leaf stops the walk at the last level with the zero it found**, while the levels
/// above it still read as present. That shape is the one a kill report has to tell apart from a
/// table that was never built (which stops higher up).
#[test]
fn a_walk_stops_at_the_entry_that_is_not_present_and_keeps_what_it_read() {
    let pool = Pool::new(16);
    let mut m = pool.mapper(Half::Low);
    m.map(
        virtual_cpu(0x40_2000),
        physical(0x4000_0000),
        Flags::user_data(),
    )
    .unwrap();
    let (_, flush) = m.unmap(virtual_cpu(0x40_2000)).unwrap();
    flush.flush(|_| {});

    let walk = m.walk(virtual_cpu(0x40_2000), |_| true);
    assert_eq!(walk.end(), WalkEnd::NotPresent);
    assert_eq!(walk.steps().len(), Fmt::LEVELS);
    assert_eq!(walk.steps()[Fmt::LEVELS - 1].entry(), 0);

    let never = m.walk(virtual_cpu(0x80_0000_0000), |_| true);
    assert_eq!(never.end(), WalkEnd::NotPresent);
    assert_eq!(
        never.steps().len(),
        1,
        "nothing was ever built under the root's second entry"
    );
}

/// **A table the caller will not let it read ends the walk without reading it**, named by its
/// address. This is what keeps a fault handler from following a corrupted entry into memory the
/// direct map does not cover.
#[test]
fn a_walk_never_reads_a_table_the_caller_refuses() {
    let pool = Pool::new(16);
    let mut m = pool.mapper(Half::Low);
    m.map(
        virtual_cpu(0x40_2000),
        physical(0x4000_0000),
        Flags::user_data(),
    )
    .unwrap();
    let next_table =
        Fmt::entry_physical_address(m.walk(virtual_cpu(0x40_2000), |_| true).steps()[0].entry());

    let walk = m.walk(virtual_cpu(0x40_2000), |table| table != next_table);
    assert_eq!(walk.end(), WalkEnd::Unreadable(next_table));
    assert_eq!(walk.steps().len(), 1);
    assert_eq!(m.walk(virtual_cpu(0x40_2000), |_| false).steps().len(), 0);
    assert_eq!(
        m.walk(virtual_cpu(0xffff_0000_0000_0000), |_| true).end(),
        WalkEnd::OtherHalf
    );
}

/// **A run that has no end is refused before it maps anything**: a count whose byte length
/// overflows and a virtual end that passes `u64::MAX` answer [`Error::BadRegion`], a physical end
/// that passes `u64::MAX` answers [`Error::PhysicalRegionOverflow`], and the tables stay empty
/// (no table frame is taken).
#[test]
fn a_range_or_span_past_the_top_of_the_address_space_is_refused_whole() {
    let pool = Pool::new(16);
    let mut m = pool.mapper(Half::Low);
    let f = Flags::kernel_data();

    assert_eq!(
        m.map_range(virtual_cpu(0x1000), physical(0x1000), u64::MAX, f),
        Err(Error::BadRegion)
    );
    assert_eq!(
        m.map_range(virtual_cpu(0x1000), physical(0x1000), (1 << 52) - 1, f),
        Err(Error::BadRegion)
    );
    assert_eq!(
        m.map_range(
            virtual_cpu(0x1000),
            physical(u64::MAX - PAGE_SIZE + 1),
            2,
            f
        ),
        Err(Error::PhysicalRegionOverflow)
    );
    let top = u64::MAX - PAGE_SIZE + 1;
    assert_eq!(
        m.map_span(
            virtual_cpu(0x1000),
            physical(top),
            2 * PAGE_SIZE,
            f,
            page_tables::PageSize::FourKibibytes
        ),
        Err(Error::PhysicalRegionOverflow)
    );
    assert_eq!(
        m.map_span(
            virtual_cpu(top),
            physical(0x1000),
            2 * PAGE_SIZE,
            f,
            page_tables::PageSize::FourKibibytes
        ),
        Err(Error::BadRegion)
    );
    assert_eq!(pool.remaining(), 16, "a refused run takes no table frame");
    assert!(m.translate(virtual_cpu(0x1000)).is_none());
}

/// **A frame the allocator returns without 4 KiB alignment is refused before it is written
/// through**, with [`Error::FrameMisaligned`], and nothing is mapped.
#[test]
fn a_misaligned_frame_from_the_allocator_is_refused() {
    let pool = Pool::new(16);
    // The allocator breaks its alignment obligation on purpose, which the mapper must catch before
    // it writes through the frame.
    let mut m = pool.mapper_over(Half::Low, || Some(physical(pool.fresh()?.get() + 8)));
    assert_eq!(
        m.map(
            virtual_cpu(0x40_0000),
            physical(0x4000_0000),
            Flags::user_data()
        ),
        Err(Error::FrameMisaligned)
    );
    assert!(m.translate(virtual_cpu(0x40_0000)).is_none());
}

/// **The public types carry the common traits**: the six format markers and the eight value types
/// bound by `Debug`, `Clone`, `Copy` (where they have it), `PartialEq`, `Eq` and `Hash`, and
/// `PageTable` and `Walk` by equality and hashing. Two equal tables hash equal, two unequal walks
/// hash differently, and `PageTable`'s `Debug` is short.
#[test]
fn the_public_types_share_the_common_traits() {
    fn marker<T: core::fmt::Debug + Clone + Copy + PartialEq + Eq + Hash>() {}
    fn value<T: core::fmt::Debug + Clone + Copy + PartialEq + Eq + Hash>() {}
    fn flush<T: core::fmt::Debug + PartialEq + Eq + Hash>() {}
    fn equal_and_hashed<T: PartialEq + Eq + Hash>() {}

    marker::<Aarch64>();
    marker::<Sv39>();
    marker::<Sv39Mae>();
    marker::<Ia32e>();
    marker::<Vtd>();
    marker::<AmdVi>();

    value::<Error>();
    value::<Flags>();
    value::<Half>();
    value::<PageSize>();
    value::<WalkStep>();
    value::<WalkEnd>();
    value::<NextMapped>();
    value::<DirectMemoryAccessRegion>();
    flush::<TranslationLookasideBufferFlush>();
    equal_and_hashed::<PageTable>();
    equal_and_hashed::<Walk>();

    fn hash_of<T: Hash>(value: &T) -> u64 {
        let mut hasher = DefaultHasher::new();
        value.hash(&mut hasher);
        hasher.finish()
    }
    let table_a = PageTable::new();
    let table_b = PageTable::new();
    assert_eq!(table_a, table_b);
    assert_eq!(hash_of(&table_a), hash_of(&table_b));

    let pool = Pool::new(16);
    let mut m = pool.mapper(Half::Low);
    m.map(
        virtual_cpu(0x1000),
        physical(0x4000_0000),
        Flags::user_data(),
    )
    .unwrap();
    m.map(
        virtual_cpu(0x2000),
        physical(0x5000_0000),
        Flags::user_data(),
    )
    .unwrap();
    let walk_a = m.walk(virtual_cpu(0x1000), |_| true);
    let walk_b = m.walk(virtual_cpu(0x1000), |_| true);
    let walk_c = m.walk(virtual_cpu(0x2000), |_| true);
    assert_eq!(walk_a, walk_b);
    assert_eq!(hash_of(&walk_a), hash_of(&walk_b));
    assert_ne!(hash_of(&walk_a), hash_of(&walk_c));

    let rendered = format!("{:?}", PageTable::new());
    assert!(rendered.contains("PageTable"), "{rendered}");
    assert!(rendered.len() < 100, "{rendered}");
}

/// `Error` is a `core::error::Error` with a message for every variant.
#[test]
fn an_error_displays_and_is_an_error() {
    fn takes_error(_: &dyn core::error::Error) {}
    for e in [
        Error::OutOfPageFrames,
        Error::VirtualAddressMisaligned,
        Error::PhysicalAddressMisaligned,
        Error::PhysicalAddressOutOfRange,
        Error::SpanLengthMisaligned,
        Error::FrameMisaligned,
        Error::AlreadyMapped,
        Error::TableInBlockSlot,
        Error::WrongHalf,
        Error::NotCanonical,
        Error::ReservedPage,
        Error::NotMapped,
        Error::InsideBlock,
        Error::UnsupportedSize,
        Error::BadRegion,
        Error::PhysicalRegionOverflow,
        Error::WritableAndExecutable,
        Error::MapperHalfNotLow,
    ] {
        takes_error(&e);
        assert!(!e.to_string().is_empty());
    }
}

/// **Each format exposes its physical address mask**: aarch64 bits [47:12], `Sv39` and `Sv39Mae`
/// bits [55:12], and IA-32e, VT-d and AMD-Vi bits [51:12].
#[test]
fn each_format_exposes_its_physical_address_mask() {
    assert_eq!(Aarch64::PHYSICAL_ADDRESS_MASK, 0x0000_ffff_ffff_f000);
    assert_eq!(Sv39::PHYSICAL_ADDRESS_MASK, 0x00ff_ffff_ffff_f000);
    assert_eq!(Sv39Mae::PHYSICAL_ADDRESS_MASK, 0x00ff_ffff_ffff_f000);
    assert_eq!(Ia32e::PHYSICAL_ADDRESS_MASK, 0x000f_ffff_ffff_f000);
    assert_eq!(Vtd::PHYSICAL_ADDRESS_MASK, 0x000f_ffff_ffff_f000);
    assert_eq!(AmdVi::PHYSICAL_ADDRESS_MASK, 0x000f_ffff_ffff_f000);
}

/// **A physical address outside the format's mask is refused as such**, and alignment is checked
/// before the mask: Aarch64's mask stops at bit 47.
#[test]
fn a_physical_address_outside_the_mask_is_refused_and_alignment_comes_first() {
    let pool = Pool::new(16);
    let mut m = pool.mapper(Half::Low);
    let too_wide = physical(0x0001_0000_0000_0000);
    let both = physical(0x0001_0000_0000_0001);
    let f = Flags::user_data();

    assert_eq!(
        m.map(virtual_cpu(0x40_0000), too_wide, f),
        Err(Error::PhysicalAddressOutOfRange)
    );
    assert_eq!(
        m.map_block(
            virtual_cpu(0x4000_0000),
            too_wide,
            PageSize::TwoMebibytes,
            f
        ),
        Err(Error::PhysicalAddressOutOfRange)
    );
    assert_eq!(
        m.map_range(virtual_cpu(0x40_0000), too_wide, 1, f),
        Err(Error::PhysicalAddressOutOfRange)
    );
    assert_eq!(
        m.map_span(
            virtual_cpu(0x40_0000),
            too_wide,
            PAGE_SIZE,
            f,
            PageSize::FourKibibytes
        ),
        Err(Error::PhysicalAddressOutOfRange)
    );

    assert_eq!(
        m.map(virtual_cpu(0x40_0000), both, f),
        Err(Error::PhysicalAddressMisaligned)
    );
    assert_eq!(
        m.map_block(virtual_cpu(0x4000_0000), both, PageSize::TwoMebibytes, f),
        Err(Error::PhysicalAddressMisaligned)
    );
    assert_eq!(
        m.map_range(virtual_cpu(0x40_0000), both, 1, f),
        Err(Error::PhysicalAddressMisaligned)
    );
    assert_eq!(
        m.map_span(
            virtual_cpu(0x40_0000),
            both,
            PAGE_SIZE,
            f,
            PageSize::FourKibibytes
        ),
        Err(Error::PhysicalAddressMisaligned)
    );
    assert_eq!(pool.remaining(), 16, "a refused mapping took a table frame");
}

/// **An allocator frame outside the mask is refused before it is dereferenced**: `map` answers
/// `PhysicalAddressOutOfRange` and never calls `physical_to_pointer` on the frame.
#[test]
fn an_out_of_range_frame_from_the_allocator_is_refused_before_dereference() {
    let pool = Pool::new(16);
    // `Pool::mapper_over`'s pointer panics on any frame the pool does not own, so a call on the
    // returned address would fail the test.
    let mut m = pool.mapper_over(Half::Low, || Some(physical(0x0001_0000_0000_0000)));
    assert_eq!(
        m.map(
            virtual_cpu(0x40_0000),
            physical(0x4000_0000),
            Flags::user_data()
        ),
        Err(Error::PhysicalAddressOutOfRange)
    );
    assert!(m.translate(virtual_cpu(0x40_0000)).is_none());
}

/// **A run whose last page lies outside the mask is refused whole**: two pages from Aarch64's last
/// in-mask page answer `PhysicalAddressOutOfRange` and leave nothing mapped, while one page there
/// maps.
#[test]
fn a_run_whose_last_page_is_outside_the_mask_is_refused_whole() {
    let last = 0x0000_ffff_ffff_f000;
    for span in [false, true] {
        let pool = Pool::new(16);
        let mut m = pool.mapper(Half::Low);
        let result = if span {
            m.map_span(
                virtual_cpu(0x40_0000),
                physical(last),
                2 * PAGE_SIZE,
                Flags::user_data(),
                PageSize::FourKibibytes,
            )
        } else {
            m.map_range(
                virtual_cpu(0x40_0000),
                physical(last),
                2,
                Flags::user_data(),
            )
        };
        assert_eq!(result, Err(Error::PhysicalAddressOutOfRange), "span {span}");
        assert_eq!(pool.remaining(), 16, "a refused run took a table frame");
        assert!(m.translate(virtual_cpu(0x40_0000)).is_none());
    }

    let pool = Pool::new(16);
    let mut m = pool.mapper(Half::Low);
    m.map_range(
        virtual_cpu(0x40_0000),
        physical(last),
        1,
        Flags::user_data(),
    )
    .unwrap();
    assert_eq!(
        m.translate(virtual_cpu(0x40_0000)).map(|(p, _)| p),
        Some(physical(last))
    );
    m.map_span(
        virtual_cpu(0x40_1000),
        physical(last),
        PAGE_SIZE,
        Flags::user_data(),
        PageSize::FourKibibytes,
    )
    .unwrap();
    assert_eq!(
        m.translate(virtual_cpu(0x40_1000)).map(|(p, _)| p),
        Some(physical(last))
    );
}

/// A frame from the allocator may hold anything. A new table must start empty all the same, or the
/// walk follows whatever was in memory.
#[test]
fn a_new_table_starts_empty_whatever_the_frame_held() {
    let pool = Pool::new(3);
    let frames = RefCell::new(Vec::new());
    let mut mapper = pool.mapper_over(Half::Low, || {
        let frame = pool.fresh()?;
        // SAFETY: this pool owns the frame, and nothing else refers to it yet.
        unsafe { pool.pointer(frame).write_bytes(0xff, 1) };
        frames.borrow_mut().push(frame);
        Some(frame)
    });
    mapper
        .map(
            VirtualCpuAddress::new(0x40_0000),
            physical(0x4000_0000),
            Flags::user_data(),
        )
        .unwrap();
    drop(mapper);
    assert_eq!(frames.borrow().len(), 3);
    for frame in frames.borrow().iter() {
        // SAFETY: the pool still owns the table, and the mapper is gone.
        let table = unsafe { &*pool.pointer(*frame) };
        assert_eq!(table.entries().iter().filter(|&&e| e != 0).count(), 1);
    }
}
