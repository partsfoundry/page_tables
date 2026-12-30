//! **Page sizes**: the 4 KiB base page and the block sizes a leaf may map.

use memory_address_kinds::PhysicalMemoryAddress;

/// 4 KiB, the smallest leaf every format here maps, and the unit every table is.
pub const PAGE_SIZE: u64 = 4096;

/// **How much one leaf maps**: a page at the bottom level, or a block one or two levels up.
///
/// The sizes are the same on all three CPU formats because they all use 4 KiB granules and 9-bit
/// indices: each level up multiplies the span by 512. The names are the byte counts rather than
/// "huge"/"giant"/"super", because those words mean different sizes in different kernels and the
/// number does not, and each name spells its unit out. A reader who knows the `x86_64` crate's
/// `Size4KiB`, `Size2MiB` and `Size1GiB` finds these by searching for that spelling.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum PageSize {
    /// A 4 KiB page, at the bottom level.
    #[doc(alias = "Size4KiB")]
    FourKibibytes,
    /// A 2 MiB block, one level up.
    #[doc(alias = "Size2MiB")]
    TwoMebibytes,
    /// A 1 GiB block, two levels up.
    #[doc(alias = "Size1GiB")]
    OneGibibyte,
}

impl PageSize {
    /// Every size, smallest first.
    pub const ALL: [PageSize; 3] = [
        PageSize::FourKibibytes,
        PageSize::TwoMebibytes,
        PageSize::OneGibibyte,
    ];

    /// How many bytes one leaf of this size maps.
    ///
    /// # Examples
    ///
    /// ```
    /// use page_tables::{PAGE_SIZE, PageSize};
    ///
    /// assert_eq!(PageSize::FourKibibytes.size_bytes(), PAGE_SIZE);
    /// assert_eq!(PageSize::TwoMebibytes.size_bytes(), 2 * 1024 * 1024);
    /// assert_eq!(PageSize::OneGibibyte.size_bytes(), 1 << 30);
    /// ```
    ///
    /// Name: provisional, minted 2026-12-09 (UTC).
    pub const fn size_bytes(self) -> u64 {
        PAGE_SIZE << (9 * self.levels_above_bottom())
    }

    /// How many levels above the bottom a leaf of this size sits: 0, 1 or 2.
    ///
    /// # Examples
    ///
    /// ```
    /// use page_tables::PageSize;
    ///
    /// assert_eq!(PageSize::FourKibibytes.levels_above_bottom(), 0);
    /// assert_eq!(PageSize::TwoMebibytes.levels_above_bottom(), 1);
    /// assert_eq!(PageSize::OneGibibyte.levels_above_bottom(), 2);
    /// ```
    pub const fn levels_above_bottom(self) -> usize {
        match self {
            PageSize::FourKibibytes => 0,
            PageSize::TwoMebibytes => 1,
            PageSize::OneGibibyte => 2,
        }
    }

    /// **The leaf size for the next step of mapping `remaining` bytes from `virtual_address` to `physical_address`**: the
    /// largest no bigger than `largest` with both addresses aligned and the leaf inside the rest.
    ///
    /// Kept out of [`Mapper::map_span`](crate::Mapper::map_span) so Kani proves it for every
    /// input: a block that overran the span would map bytes nobody asked for, such as a writable
    /// alias of the kernel image (`a_chosen_leaf_is_aligned_and_inside_the_span`,
    /// `the_chosen_leaf_is_the_largest_that_fits`).
    ///
    /// It reads the bits of a virtual address of either kind.
    ///
    /// Answers [`PageSize::FourKibibytes`] when nothing larger fits, including when `remaining` is less
    /// than a page; the caller is the one that knows a span must be page-aligned and whole.
    ///
    /// # Examples
    ///
    /// ```
    /// use memory_address_kinds::PhysicalMemoryAddress;
    /// use page_tables::PageSize;
    ///
    /// let aligned = PageSize::largest_fitting(
    ///     0x20_0000,
    ///     PhysicalMemoryAddress::new(0x8000_0000),
    ///     2 * 1024 * 1024,
    ///     PageSize::OneGibibyte,
    /// );
    /// assert_eq!(aligned, PageSize::TwoMebibytes);
    /// let unaligned = PageSize::largest_fitting(
    ///     0x20_1000,
    ///     PhysicalMemoryAddress::new(0x8000_0000),
    ///     2 * 1024 * 1024,
    ///     PageSize::OneGibibyte,
    /// );
    /// assert_eq!(unaligned, PageSize::FourKibibytes);
    /// ```
    pub const fn largest_fitting(
        virtual_address: u64,
        physical_address: PhysicalMemoryAddress,
        remaining: u64,
        largest: PageSize,
    ) -> PageSize {
        let physical_address = physical_address.get();
        // Written out rather than looped over `ALL`, so the proof below is over straight-line
        // arithmetic. Every size is a power of two, so alignment is a mask test, not a division.
        const fn fits(
            virtual_address: u64,
            physical_address: u64,
            remaining: u64,
            size: PageSize,
        ) -> bool {
            let bytes = size.size_bytes();
            (virtual_address | physical_address) & (bytes - 1) == 0 && remaining >= bytes
        }
        let allowed = largest.levels_above_bottom();
        if allowed >= 2
            && fits(
                virtual_address,
                physical_address,
                remaining,
                PageSize::OneGibibyte,
            )
        {
            PageSize::OneGibibyte
        } else if allowed >= 1
            && fits(
                virtual_address,
                physical_address,
                remaining,
                PageSize::TwoMebibytes,
            )
        {
            PageSize::TwoMebibytes
        } else {
            PageSize::FourKibibytes
        }
    }
}
