//! **The shared walk**: descending a format's levels, allocating intermediate tables and writing
//! a leaf, and why a mapping was refused.

use memory_address_kinds::{PhysicalMemoryAddress, VirtualCpuAddress};

use super::*;

use crate::page_format::check_half;

/// Why this crate refused a call.
///
/// Name: ratified 2026-12-27 (UTC).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Error {
    /// Ran out of frames while building intermediate tables.
    OutOfPageFrames,
    /// A virtual address is not aligned as the mapping needs.
    ///
    /// Name: provisional, minted 2026-12-30 (UTC).
    VirtualAddressMisaligned,
    /// A physical address is not aligned as the mapping needs, including an unaligned
    /// [`DirectMemoryAccessRegion`] base and an unaligned AMD-Vi device-table root.
    ///
    /// Name: provisional, minted 2026-12-30 (UTC).
    PhysicalAddressMisaligned,
    /// A physical address or allocator frame has a bit outside the format's
    /// [`PageFormat::PHYSICAL_ADDRESS_MASK`].
    ///
    /// Name: provisional, minted 2026-12-30 (UTC).
    PhysicalAddressOutOfRange,
    /// A [`Mapper::map_span`] length is not a multiple of [`PAGE_SIZE`].
    ///
    /// Name: provisional, minted 2026-12-30 (UTC).
    SpanLengthMisaligned,
    /// A frame the allocator returned is not page-aligned.
    ///
    /// Name: provisional, minted 2026-12-30 (UTC).
    FrameMisaligned,
    /// Something is already mapped here.
    ///
    /// **Load-bearing, not defensive.** Refusing to overwrite is what forces break-before-make: to
    /// change a mapping you must `unmap` (which hands you a [`TranslationLookasideBufferFlush`]) and then `map`. Silently
    /// overwriting would go valid → valid (which the hardware may reject) *and* leak the old frame.
    AlreadyMapped,
    /// A table pointer occupies the slot a block would take, so replacing it would orphan the
    /// table frame the mapper does not own to free.
    ///
    /// Name: provisional, minted 2026-12-30 (UTC).
    TableInBlockSlot,
    /// This address belongs to the *other* half. Mapping a kernel address into
    /// the user tables would silently do nothing: the hardware would never consult this table for
    /// that address. Catching it here turns a mystery into an error.
    WrongHalf,
    /// The address is canonical to neither half of the address space.
    ///
    /// Name: provisional, minted 2026-12-30 (UTC).
    NotCanonical,
    /// **The leaf would reach the top of the low half that the format keeps unmapped**
    /// ([`PageFormat::LOW_HALF_MAPPING_END`]): `Ia32e`'s last user page.
    ///
    /// Name: provisional, minted 2026-12-08 (UTC).
    ReservedPage,
    /// Nothing is mapped at this address, so there is nothing to unmap.
    NotMapped,
    /// **This page is part of a block**, so it cannot be unmapped on its own: `unmap` takes 4 KiB
    /// and a block is 2 MiB or 1 GiB of one entry. Splitting the block would be the way to honor
    /// the request, and nothing here does that (see the crate header).
    ///
    /// Name: ratified 2026-11-20 (UTC).
    InsideBlock,
    /// The format has no leaf of the size asked for ([`PageFormat::block_entry`] declined).
    ///
    /// Name: ratified 2026-11-20 (UTC).
    UnsupportedSize,
    /// **A virtual region that is not a region**: a page count whose byte length overflows `u64`,
    /// or a range or span whose virtual end passes `u64::MAX`, so it has no end. Refusing it whole
    /// is what stops the walk from wrapping into addresses *outside* it.
    BadRegion,
    /// **A physical region that is not a region**: [`domain::grant_pages`]'s `base + size`, or a
    /// range or span whose physical end passes `u64::MAX`, so it has no end.
    ///
    /// Name: provisional, minted 2026-12-30 (UTC).
    PhysicalRegionOverflow,
    /// **The address space already maps this frame with flags that, beside these, would make the
    /// page writable through one mapping and executable through the other**
    /// ([`Flags::makes_writable_executable_pair`]). Nothing in this crate returns it: a caller that
    /// tracks aliases may, because only the caller knows what else a space maps.
    ///
    /// Name: ratified 2026-11-20 (UTC).
    WritableAndExecutable,
    /// [`Mapper::next_mapped`] needs a mapper of the low half, which is the only half it lists.
    ///
    /// Name: provisional, minted 2026-12-30 (UTC).
    MapperHalfNotLow,
}

impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            Error::OutOfPageFrames => "the allocator has no page frame for a table",
            Error::VirtualAddressMisaligned => {
                "the virtual address is not aligned as the mapping needs"
            }
            Error::PhysicalAddressMisaligned => {
                "the physical address is not aligned as the mapping needs"
            }
            Error::PhysicalAddressOutOfRange => {
                "the physical address is outside the bits the format can encode"
            }
            Error::SpanLengthMisaligned => "the span length is not a multiple of the page size",
            Error::FrameMisaligned => "the allocator returned a frame that is not page-aligned",
            Error::AlreadyMapped => "something is already mapped here",
            Error::TableInBlockSlot => "a table already occupies the slot a block would take",
            Error::WrongHalf => "the address belongs to the other half of the address space",
            Error::NotCanonical => "the address belongs to neither half of the address space",
            Error::ReservedPage => "the address is in the top page of the low half, kept unmapped",
            Error::NotMapped => "nothing is mapped at this address",
            Error::InsideBlock => "the page is part of a block and cannot be unmapped alone",
            Error::UnsupportedSize => "the format has no leaf of that size",
            Error::BadRegion => "the virtual region has no end inside the address space",
            Error::PhysicalRegionOverflow => {
                "the physical region has no end inside the address space"
            }
            Error::WritableAndExecutable => {
                "the mapping would make a frame writable and executable in one space"
            }
            Error::MapperHalfNotLow => {
                "the mapper is not for the low half, which is the only half listed"
            }
        })
    }
}

impl core::error::Error for Error {}

/// Builds page tables, for any [`PageFormat`].
///
/// # Safety contract
///
/// The mapper dereferences physical addresses through `physical_to_pointer`. That is sound while
/// the memory management unit (MMU) is off, so an address is a physical one (how the first table is built), or while physical memory
/// is identity- or direct-mapped by a known transform (how tables are edited afterwards). The host
/// tests pass the identity, since a host allocation's address serves as a physical one.
///
#[doc = include_str!("mapper/which_virtual_address.md")]
pub struct Mapper<A, P, F, V = VirtualCpuAddress>
where
    A: FnMut() -> Option<PhysicalMemoryAddress>,
    P: Fn(PhysicalMemoryAddress) -> *mut PageTable,
    F: PageFormat,
    V: VirtualAddressKind,
{
    root: PhysicalMemoryAddress,
    half: Half,
    allocate_page_frame: A,
    pub(crate) physical_to_pointer: P,
    _fmt: PhantomData<(F, V)>,
}

impl<A, P, F, V> Mapper<A, P, F, V>
where
    A: FnMut() -> Option<PhysicalMemoryAddress>,
    P: Fn(PhysicalMemoryAddress) -> *mut PageTable,
    F: PageFormat,
    V: VirtualAddressKind,
{
    /// # Safety
    /// `root` must be a page-aligned frame that is zeroed, or that holds tables of format `F` built
    /// under this contract, and `physical_to_pointer` must satisfy the contract in the type's docs.
    /// While this mapper is in use, nothing else in software may write `root` or a table reachable
    /// from it, and nothing else may read one while this mapper writes.
    ///
    /// Every frame `allocate_page_frame` returns must also be page-aligned, owned exclusively by this
    /// mapper from the moment it is returned (no live leaf maps it, and nothing else holds a
    /// reference into it), and reachable through `physical_to_pointer`. The safe methods zero each such
    /// frame through that pointer, so a frame that breaks any of these makes safe code reach
    /// undefined behavior. A misaligned or out-of-range frame is refused with
    /// [`Error::FrameMisaligned`] or [`Error::PhysicalAddressOutOfRange`] before it is touched; the
    /// rest the mapper cannot check.
    #[doc = include_str!("mapper/new.md")]
    pub unsafe fn new(
        root: PhysicalMemoryAddress,
        half: Half,
        allocate_page_frame: A,
        physical_to_pointer: P,
    ) -> Self {
        Self {
            root,
            half,
            allocate_page_frame,
            physical_to_pointer,
            _fmt: PhantomData,
        }
    }

    /// Take a frame from the allocator and zero it, before it becomes reachable by the hardware, or
    /// the walk reads whatever garbage was in RAM and follows it. A misaligned frame is refused
    /// before it is written through.
    fn fresh_table(&mut self) -> Result<PhysicalMemoryAddress, Error> {
        let new = (self.allocate_page_frame)().ok_or(Error::OutOfPageFrames)?;
        if !new.is_multiple_of(PAGE_SIZE) {
            return Err(Error::FrameMisaligned);
        }
        if new.get() & !F::PHYSICAL_ADDRESS_MASK != 0 {
            return Err(Error::PhysicalAddressOutOfRange);
        }
        // SAFETY: a fresh, page-aligned frame the allocator gave up exclusively, reachable through
        // `physical_to_pointer`, per `new`'s contract.
        unsafe {
            (self.physical_to_pointer)(new).write_bytes(0, 1);
        }
        Ok(new)
    }

    /// The physical address of the top-level table.
    pub fn root(&self) -> PhysicalMemoryAddress {
        self.root
    }

    /// Which half of the address space this mapper builds into.
    pub fn half(&self) -> Half {
        self.half
    }

    /// Map one 4 KiB page. Walks the levels, creating tables as needed, and writes a leaf at the
    /// bottom.
    ///
    /// # Errors
    ///
    /// - [`Error::WrongHalf`]: `virtual_address` is in the other half for `self.half()`.
    /// - [`Error::NotCanonical`]: `virtual_address` is canonical to neither half.
    /// - [`Error::ReservedPage`]: `self.half()` is [`Half::Low`] and `virtual_address` is at or
    ///   above [`PageFormat::LOW_HALF_MAPPING_END`].
    /// - [`Error::VirtualAddressMisaligned`]: `virtual_address` is not 4 KiB-aligned.
    /// - [`Error::PhysicalAddressMisaligned`]: `physical_address` is not 4 KiB-aligned.
    /// - [`Error::PhysicalAddressOutOfRange`]: `physical_address` has a bit outside
    ///   [`PageFormat::PHYSICAL_ADDRESS_MASK`].
    /// - [`Error::OutOfPageFrames`]: the allocator returns `None` for an intermediate table.
    /// - [`Error::FrameMisaligned`]: the allocator returns a frame not 4 KiB-aligned.
    /// - [`Error::PhysicalAddressOutOfRange`]: the allocator returns a frame with a bit outside
    ///   the mask.
    /// - [`Error::AlreadyMapped`]: a leaf is already present at `virtual_address`, or a block entry
    ///   lies above it.
    #[doc = include_str!("mapper/map.md")]
    pub fn map(
        &mut self,
        virtual_address: V,
        physical_address: PhysicalMemoryAddress,
        flags: Flags,
    ) -> Result<(), Error> {
        let virtual_address = virtual_address.get();
        // The hardware selects the table set from the top bits before it touches an index, so
        // mapping a high address into the low tables would build a mapping the CPU never consults.
        check_half::<F>(self.half, virtual_address)?;
        if self.half == Half::Low && virtual_address >= F::LOW_HALF_MAPPING_END {
            return Err(Error::ReservedPage);
        }
        if !virtual_address.is_multiple_of(PAGE_SIZE) {
            return Err(Error::VirtualAddressMisaligned);
        }
        if !physical_address.is_multiple_of(PAGE_SIZE) {
            return Err(Error::PhysicalAddressMisaligned);
        }
        if physical_address.get() & !F::PHYSICAL_ADDRESS_MASK != 0 {
            return Err(Error::PhysicalAddressOutOfRange);
        }

        let mut table_physical_address = self.root;

        // Descend through every level but the last, creating intermediate tables as we go.
        for level in 0..F::LEVELS - 1 {
            let i = F::index(virtual_address, level);

            // SAFETY: `table_physical_address` is a page-aligned table, per the type's contract.
            let entry = unsafe {
                &mut (*(self.physical_to_pointer)(table_physical_address)).entries_mut()[i]
            };

            if !F::is_present(*entry) {
                let new = self.fresh_table()?;

                *entry = F::table_entry(new, level);
            } else if F::is_block(*entry) {
                // A block already maps this address. Descending would take the block's frame for
                // a page table and write a leaf into somebody's data.
                return Err(Error::AlreadyMapped);
            }

            table_physical_address = F::entry_physical_address(*entry);
        }

        // The leaf.
        let i = F::index(virtual_address, F::LEVELS - 1);
        // SAFETY: as above.
        let entry =
            unsafe { &mut (*(self.physical_to_pointer)(table_physical_address)).entries_mut()[i] };

        if F::is_present(*entry) {
            return Err(Error::AlreadyMapped);
        }

        *entry = F::leaf_entry(physical_address, flags);

        Ok(())
    }

    /// **Map one leaf of `size`**: a 4 KiB page (exactly [`map`](Self::map)), or a 2 MiB or 1 GiB
    /// block written one or two levels up, with the tables above it created as needed.
    ///
    /// # Errors
    ///
    /// - For [`PageSize::FourKibibytes`] it delegates to [`map`](Self::map) and returns that
    ///   method's errors.
    /// - [`Error::WrongHalf`] and [`Error::NotCanonical`]: as in [`map`](Self::map).
    /// - [`Error::ReservedPage`]: a low-half mapping's `virtual_address + size.size_bytes()` passes
    ///   [`PageFormat::LOW_HALF_MAPPING_END`].
    /// - [`Error::VirtualAddressMisaligned`]: `virtual_address` is not a multiple of
    ///   `size.size_bytes()`.
    /// - [`Error::PhysicalAddressMisaligned`]: `physical_address` is not a multiple of
    ///   `size.size_bytes()`.
    /// - [`Error::PhysicalAddressOutOfRange`]: `physical_address` or an allocator frame has a bit
    ///   outside [`PageFormat::PHYSICAL_ADDRESS_MASK`].
    /// - [`Error::UnsupportedSize`]: the format has no leaf of `size` (`Vtd` and `AmdVi` for 2 MiB
    ///   or 1 GiB).
    /// - [`Error::OutOfPageFrames`], [`Error::FrameMisaligned`] and
    ///   [`Error::PhysicalAddressOutOfRange`]: from the allocator, as in [`map`](Self::map).
    /// - [`Error::AlreadyMapped`]: a block lies above the slot, or a leaf is already present.
    /// - [`Error::TableInBlockSlot`]: a table pointer occupies the slot the block would take, even
    ///   an empty one: taking over a table slot would orphan the table frame, and the mapper does
    ///   not own frames to free them.
    #[doc = include_str!("mapper/map_block.md")]
    pub fn map_block(
        &mut self,
        virtual_address: V,
        physical_address: PhysicalMemoryAddress,
        size: PageSize,
        flags: Flags,
    ) -> Result<(), Error> {
        if size == PageSize::FourKibibytes {
            return self.map(virtual_address, physical_address, flags);
        }
        let virtual_address = virtual_address.get();
        check_half::<F>(self.half, virtual_address)?;
        let bytes = size.size_bytes();
        // A low-half address is below `1 << SPLIT_SHIFT`, so the sum cannot wrap.
        if self.half == Half::Low && virtual_address + bytes > F::LOW_HALF_MAPPING_END {
            return Err(Error::ReservedPage);
        }
        if !virtual_address.is_multiple_of(bytes) {
            return Err(Error::VirtualAddressMisaligned);
        }
        if !physical_address.is_multiple_of(bytes) {
            return Err(Error::PhysicalAddressMisaligned);
        }
        if physical_address.get() & !F::PHYSICAL_ADDRESS_MASK != 0 {
            return Err(Error::PhysicalAddressOutOfRange);
        }
        let leaf = F::block_entry(physical_address, flags, size).ok_or(Error::UnsupportedSize)?;
        // Every CPU format here has at least three levels, so a 1 GiB block (two up) always has a
        // level to sit at; a format with fewer would have declined above.
        let leaf_level = F::LEVELS - 1 - size.levels_above_bottom();

        let mut table_physical_address = self.root;
        for level in 0..leaf_level {
            let i = F::index(virtual_address, level);
            // SAFETY: `table_physical_address` is a page-aligned table, per the type's contract.
            let entry = unsafe {
                &mut (*(self.physical_to_pointer)(table_physical_address)).entries_mut()[i]
            };
            if !F::is_present(*entry) {
                let new = self.fresh_table()?;
                *entry = F::table_entry(new, level);
            } else if F::is_block(*entry) {
                return Err(Error::AlreadyMapped);
            }
            table_physical_address = F::entry_physical_address(*entry);
        }

        let i = F::index(virtual_address, leaf_level);
        // SAFETY: as above.
        let entry =
            unsafe { &mut (*(self.physical_to_pointer)(table_physical_address)).entries_mut()[i] };
        if F::is_present(*entry) {
            return Err(if F::is_block(*entry) {
                Error::AlreadyMapped
            } else {
                Error::TableInBlockSlot
            });
        }
        *entry = leaf;
        Ok(())
    }

    /// **Map `len` bytes from `virtual_address` to `physical_address` in the largest leaves that fit**, none larger than
    /// `largest`: the direct map's shape, a 4 KiB head, blocks through the middle, a 4 KiB tail.
    ///
    /// A block is used only where it lies inside the span and both addresses are aligned to it
    /// ([`PageSize::largest_fitting`], where that is proved), so this maps exactly the pages
    /// [`map_range`](Self::map_range) would. `largest` is the caller's, because only it knows what
    /// the machine supports (x86 has 1 GiB leaves only where `CPUID` says so). `virtual_address`, `physical_address` and `len`
    /// must be page-aligned.
    ///
    /// # Errors
    ///
    /// - [`Error::SpanLengthMisaligned`]: `len` is not a multiple of [`PAGE_SIZE`].
    /// - [`Error::BadRegion`]: `virtual_address + len` passes `u64::MAX`.
    /// - [`Error::PhysicalRegionOverflow`]: `physical_address + len` passes `u64::MAX`.
    /// - [`Error::PhysicalAddressMisaligned`]: a `physical_address` that is not 4 KiB-aligned.
    /// - [`Error::PhysicalAddressOutOfRange`]: `physical_address` or the last page of a non-empty
    ///   span has a bit outside [`PageFormat::PHYSICAL_ADDRESS_MASK`].
    /// - [`Error::WrongHalf`], [`Error::NotCanonical`], [`Error::ReservedPage`],
    ///   [`Error::VirtualAddressMisaligned`] for a `virtual_address` that is not 4 KiB-aligned
    ///   when the span is not empty, [`Error::PhysicalAddressOutOfRange`],
    ///   [`Error::UnsupportedSize`], [`Error::OutOfPageFrames`], [`Error::FrameMisaligned`],
    ///   [`Error::AlreadyMapped`] and [`Error::TableInBlockSlot`]: from the per-leaf
    ///   [`map_block`](Self::map_block) call, for the input each names there. A span that is not
    ///   aligned to a block is mapped with smaller leaves, so the block alignment causes do not
    ///   arise here.
    ///
    /// The inputs of the first five bullets are refused before anything is mapped; an error from
    /// `map_block` can leave earlier leaves mapped.
    #[doc = include_str!("mapper/map_span.md")]
    pub fn map_span(
        &mut self,
        virtual_address: V,
        physical_address: PhysicalMemoryAddress,
        len: u64,
        flags: Flags,
        largest: PageSize,
    ) -> Result<(), Error> {
        let virtual_address = virtual_address.get();
        if !len.is_multiple_of(PAGE_SIZE) {
            return Err(Error::SpanLengthMisaligned);
        }
        // A span that runs past the top of the address space has no end: refuse it whole, before
        // anything is mapped, so no address below wraps.
        if virtual_address.checked_add(len).is_none() {
            return Err(Error::BadRegion);
        }
        if physical_address.checked_add(len).is_none() {
            return Err(Error::PhysicalRegionOverflow);
        }
        if !physical_address.get().is_multiple_of(PAGE_SIZE) {
            return Err(Error::PhysicalAddressMisaligned);
        }
        if physical_address.get() & !F::PHYSICAL_ADDRESS_MASK != 0 {
            return Err(Error::PhysicalAddressOutOfRange);
        }
        if len != 0 {
            let last_page = PhysicalMemoryAddress::new(physical_address.get() + len - PAGE_SIZE);
            if last_page.get() & !F::PHYSICAL_ADDRESS_MASK != 0 {
                return Err(Error::PhysicalAddressOutOfRange);
            }
        }
        let mut done = 0;
        while done < len {
            let size = PageSize::largest_fitting(
                virtual_address + done,
                PhysicalMemoryAddress::new(physical_address.get() + done),
                len - done,
                largest,
            );
            self.map_block(
                V::new(virtual_address + done),
                PhysicalMemoryAddress::new(physical_address.get() + done),
                size,
                flags,
            )?;
            done += size.size_bytes();
        }
        Ok(())
    }

    /// Map `count` consecutive pages. A run that fails partway leaves what was mapped before the
    /// error mapped.
    ///
    /// # Errors
    ///
    /// - [`Error::BadRegion`]: `count * PAGE_SIZE` overflows `u64`, or
    ///   `virtual_address + count * PAGE_SIZE` passes `u64::MAX`.
    /// - [`Error::PhysicalRegionOverflow`]: `physical_address + count * PAGE_SIZE` passes
    ///   `u64::MAX`.
    /// - [`Error::PhysicalAddressMisaligned`]: a `physical_address` that is not 4 KiB-aligned.
    /// - [`Error::PhysicalAddressOutOfRange`]: `physical_address` or the last page of a non-empty
    ///   run has a bit outside [`PageFormat::PHYSICAL_ADDRESS_MASK`].
    /// - [`Error::WrongHalf`], [`Error::NotCanonical`], [`Error::ReservedPage`],
    ///   [`Error::VirtualAddressMisaligned`] for a `virtual_address` that is not 4 KiB-aligned
    ///   when the run is not empty, [`Error::PhysicalAddressOutOfRange`],
    ///   [`Error::OutOfPageFrames`], [`Error::FrameMisaligned`] and [`Error::AlreadyMapped`]:
    ///   from the per-page [`map`](Self::map) call, for the input each names there. The block
    ///   alignment causes do not arise here.
    ///
    /// The pre-check inputs (the first four bullets) are refused before anything is mapped; an
    /// error from `map` can leave earlier pages mapped.
    #[doc = include_str!("mapper/map_range.md")]
    pub fn map_range(
        &mut self,
        virtual_address: V,
        physical_address: PhysicalMemoryAddress,
        count: u64,
        flags: Flags,
    ) -> Result<(), Error> {
        let virtual_address = virtual_address.get();
        let span = count.checked_mul(PAGE_SIZE).ok_or(Error::BadRegion)?;
        if virtual_address.checked_add(span).is_none() {
            return Err(Error::BadRegion);
        }
        if physical_address.checked_add(span).is_none() {
            return Err(Error::PhysicalRegionOverflow);
        }
        if !physical_address.get().is_multiple_of(PAGE_SIZE) {
            return Err(Error::PhysicalAddressMisaligned);
        }
        if physical_address.get() & !F::PHYSICAL_ADDRESS_MASK != 0 {
            return Err(Error::PhysicalAddressOutOfRange);
        }
        if count != 0 {
            let last_page = PhysicalMemoryAddress::new(physical_address.get() + span - PAGE_SIZE);
            if last_page.get() & !F::PHYSICAL_ADDRESS_MASK != 0 {
                return Err(Error::PhysicalAddressOutOfRange);
            }
        }
        for i in 0..count {
            self.map(
                V::new(virtual_address + i * PAGE_SIZE),
                PhysicalMemoryAddress::new(physical_address.get() + i * PAGE_SIZE),
                flags,
            )?;
        }
        Ok(())
    }

    /// Remove a mapping, and return the physical frame it pointed at, which the caller took from the
    /// frame allocator and must give back. Only the leaf is cleared: break-before-make remaps the
    /// same address at once, so the tables stay. Teardown does not use this.
    ///
    /// Returns a [`TranslationLookasideBufferFlush`] you cannot ignore.
    ///
    /// # Errors
    ///
    /// - [`Error::WrongHalf`]: `virtual_address` is in the other half.
    /// - [`Error::NotCanonical`]: `virtual_address` is canonical to neither half.
    /// - [`Error::VirtualAddressMisaligned`]: `virtual_address` is not 4 KiB-aligned.
    /// - [`Error::NotMapped`]: no present entry leads to `virtual_address`.
    /// - [`Error::InsideBlock`]: an intermediate entry above `virtual_address` is a block.
    #[doc = include_str!("mapper/unmap.md")]
    pub fn unmap(
        &mut self,
        virtual_address: V,
    ) -> Result<(PhysicalMemoryAddress, TranslationLookasideBufferFlush<V>), Error> {
        let virtual_address = virtual_address.get();
        check_half::<F>(self.half, virtual_address)?;
        if !virtual_address.is_multiple_of(PAGE_SIZE) {
            return Err(Error::VirtualAddressMisaligned);
        }

        let mut table_physical_address = self.root;

        for level in 0..F::LEVELS - 1 {
            let i = F::index(virtual_address, level);
            // SAFETY: per the type's contract.
            let entry =
                unsafe { (*(self.physical_to_pointer)(table_physical_address)).entries()[i] };
            if !F::is_present(entry) {
                return Err(Error::NotMapped);
            }
            if F::is_block(entry) {
                return Err(Error::InsideBlock);
            }
            table_physical_address = F::entry_physical_address(entry);
        }

        let i = F::index(virtual_address, F::LEVELS - 1);
        // SAFETY: per the type's contract.
        let entry =
            unsafe { &mut (*(self.physical_to_pointer)(table_physical_address)).entries_mut()[i] };

        if !F::is_present(*entry) {
            return Err(Error::NotMapped);
        }

        let physical_address = F::entry_physical_address(*entry);

        // Break: the entry becomes invalid *before* anything else happens.
        *entry = 0;

        Ok((
            physical_address,
            TranslationLookasideBufferFlush {
                virtual_address: V::new(virtual_address),
            },
        ))
    }

    /// **Cut the intermediate table at physical `table` out of the walk that reaches `virtual_address`**, and
    /// return `(base, span)`, the aligned range it translated, which now translates to nothing.
    /// `None` when the walk to `virtual_address` never passes through `table`, which a caller cutting tables
    /// top-down meets for every table below the first. Nothing is freed, and the root is never a
    /// candidate, since no entry points at it.
    ///
    /// The kernel cuts a table whose page is about to be handed back (`revoke::revoke_region`): one
    /// store makes the page unreachable, where clearing its leaves would leave it linked. The
    /// [`TranslationLookasideBufferFlush`]'s [`address`](TranslationLookasideBufferFlush::address) is `base`, and it must be discharged by an
    /// invalidation that reaches non-leaf entries for the whole span (a by-ASID flush does).
    #[doc = include_str!("mapper/unlink_table.md")]
    pub fn unlink_table(
        &mut self,
        virtual_address: V,
        table: PhysicalMemoryAddress,
    ) -> Option<(V, u64, TranslationLookasideBufferFlush<V>)> {
        let virtual_address = virtual_address.get();
        if !F::is_in_half(self.half, virtual_address) {
            return None;
        }
        let mut table_physical_address = self.root;
        for level in 0..F::LEVELS - 1 {
            let i = F::index(virtual_address, level);
            // SAFETY: `table_physical_address` is a page-aligned table, per the type's contract.
            let entry = unsafe {
                &mut (*(self.physical_to_pointer)(table_physical_address)).entries_mut()[i]
            };
            if !F::is_present(*entry) || F::is_block(*entry) {
                return None;
            }
            if F::entry_physical_address(*entry) == table {
                // The table one level down translates the span one entry at `level` covers.
                let span = PAGE_SIZE << (9 * (F::LEVELS - 1 - level));
                let base = V::new(virtual_address & !(span - 1));
                // Break: no walk can reach `table` from here after this store.
                *entry = 0;
                return Some((
                    base,
                    span,
                    TranslationLookasideBufferFlush {
                        virtual_address: base,
                    },
                ));
            }
            table_physical_address = F::entry_physical_address(*entry);
        }
        None
    }

    /// Walk the tables and report what a virtual address actually maps to. This is what the hardware
    /// does on every access, in silicon, and it is worth having in software: it is the only way to
    /// *check* that the tables say what you think they say.
    #[doc = include_str!("mapper/translate.md")]
    pub fn translate(&self, virtual_address: V) -> Option<(PhysicalMemoryAddress, Flags)> {
        let virtual_address = virtual_address.get();
        if !F::is_in_half(self.half, virtual_address) {
            return None;
        }

        let mut table_physical_address = self.root;

        for level in 0..F::LEVELS - 1 {
            let i = F::index(virtual_address, level);
            // SAFETY: per the type's contract.
            let entry =
                unsafe { (*(self.physical_to_pointer)(table_physical_address)).entries()[i] };

            if !F::is_present(entry) {
                return None;
            }
            if F::is_block(entry) {
                // The walk ends early: this entry maps the whole span it covers. The span is
                // what the remaining index bits and the page offset address, together.
                let span = PAGE_SIZE << (9 * (F::LEVELS - 1 - level));
                let base = F::entry_physical_address(entry).get() & !(span - 1);
                return Some((
                    PhysicalMemoryAddress::new(base + (virtual_address & (span - 1))),
                    F::leaf_flags(entry),
                ));
            }
            table_physical_address = F::entry_physical_address(entry);
        }

        let i = F::index(virtual_address, F::LEVELS - 1);
        // SAFETY: per the type's contract.
        let entry = unsafe { (*(self.physical_to_pointer)(table_physical_address)).entries()[i] };

        if !F::is_present(entry) {
            return None;
        }

        let offset = virtual_address % PAGE_SIZE;
        Some((
            PhysicalMemoryAddress::new(F::entry_physical_address(entry).get() + offset),
            F::leaf_flags(entry),
        ))
    }

    /// **[`translate`](Self::translate), keeping every entry it read**: for a report about a walk
    /// that failed, where "not mapped" is the question and not the answer. Which level stopped, and
    /// what was written there, is what tells a cleared entry from a table that was never built or a
    /// frame somebody else wrote into.
    ///
    /// `readable` is asked about every table before it is read, the root included, and a table it
    /// refuses ends the walk as [`WalkEnd::Unreadable`]. A failed walk is by definition one whose
    /// tables may hold garbage, and following a garbage address through `physical_to_pointer` from a fault
    /// handler would fault the kernel; the caller says which frames are safe to read.
    ///
    /// Name: ratified 2026-11-20 (UTC).
    #[doc = include_str!("mapper/walk.md")]
    pub fn walk(
        &self,
        virtual_address: V,
        readable: impl Fn(PhysicalMemoryAddress) -> bool,
    ) -> Walk {
        let virtual_address = virtual_address.get();
        const {
            assert!(F::LEVELS <= MAXIMUM_WALK);
        }
        const NO_STEP: WalkStep = WalkStep {
            table: PhysicalMemoryAddress::new(0),
            index: 0,
            entry: 0,
        };
        let mut walk = Walk {
            steps: [NO_STEP; MAXIMUM_WALK],
            step_count: 0,
            end: WalkEnd::OtherHalf,
        };
        if let Err(e) = check_half::<F>(self.half, virtual_address) {
            walk.end = match e {
                Error::WrongHalf => WalkEnd::OtherHalf,
                Error::NotCanonical => WalkEnd::NotCanonical,
                _ => unreachable!("check_half returns WrongHalf or NotCanonical"),
            };
            return walk;
        }
        let mut table = self.root;
        for level in 0..F::LEVELS {
            if !readable(table) {
                walk.end = WalkEnd::Unreadable(table);
                return walk;
            }
            let index = F::index(virtual_address, level);
            // SAFETY: per the type's contract, for a table `readable` admitted.
            let entry = unsafe { (*(self.physical_to_pointer)(table)).entries()[index] };
            walk.steps[walk.step_count] = WalkStep {
                table,
                index,
                entry,
            };
            walk.step_count += 1;
            walk.end = if !F::is_present(entry) {
                WalkEnd::NotPresent
            } else if level == F::LEVELS - 1 {
                WalkEnd::Mapped
            } else if F::is_block(entry) {
                WalkEnd::Block
            } else {
                table = F::entry_physical_address(entry);
                continue;
            };
            return walk;
        }
        walk
    }
}

/// The most levels any format here has: four (aarch64's 4 KiB granule, `Ia32e`). One spare, so a
/// fifth-level format would be caught by its own walk's length rather than by an index panic.
const MAXIMUM_WALK: usize = 5;

/// One level of a [`Walk`]: the table read, the index read at, and the raw entry found there.
///
/// Name: ratified 2026-11-20 (UTC).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct WalkStep {
    table: PhysicalMemoryAddress,
    index: usize,
    entry: u64,
}

impl WalkStep {
    /// The table's physical address.
    ///
    /// Name: provisional, minted 2026-12-28 (UTC).
    pub const fn table(&self) -> PhysicalMemoryAddress {
        self.table
    }

    /// The index the address selects in it.
    ///
    /// Name: provisional, minted 2026-12-28 (UTC).
    pub const fn index(&self) -> usize {
        self.index
    }

    /// The entry, raw, in the format's encoding.
    ///
    /// Name: provisional, minted 2026-12-28 (UTC).
    pub const fn entry(&self) -> u64 {
        self.entry
    }
}

/// How a [`Walk`] stopped.
///
/// Name: ratified 2026-11-20 (UTC).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum WalkEnd {
    /// A present leaf at the last level.
    Mapped,
    /// A present block entry above the last level.
    Block,
    /// The last step's entry is not present.
    NotPresent,
    /// The next table, at this physical address, was refused by the caller's `readable`.
    Unreadable(PhysicalMemoryAddress),
    /// The address is in the other half, so this mapper's tables never see it. No steps.
    OtherHalf,
    /// The address is canonical to neither half of the address space. No steps.
    ///
    /// Name: provisional, minted 2026-12-30 (UTC).
    NotCanonical,
}

/// **The entries a walk read, root first**, from [`Mapper::walk`].
///
/// Name: ratified 2026-11-20 (UTC).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Walk {
    steps: [WalkStep; MAXIMUM_WALK],
    step_count: usize,
    end: WalkEnd,
}

impl Walk {
    /// Every level read, root first.
    pub fn steps(&self) -> &[WalkStep] {
        &self.steps[..self.step_count]
    }

    /// Why the walk stopped where it did.
    pub fn end(&self) -> WalkEnd {
        self.end
    }
}
