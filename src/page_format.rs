//! **The seam between the shared walk and a hardware page-table format**, the address-space
//! halves it splits on, and the user virtual-address gate built from them.

use memory_address_kinds::{PhysicalMemoryAddress, VirtualCpuAddress};

use super::*;

mod private {
    use super::{Aarch64, AmdVi, Ia32e, Sv39, Sv39Mae, Vtd};

    /// Only this module's parent names it, so no other crate can add a format.
    pub trait Sealed {}

    impl Sealed for Aarch64 {}

    impl Sealed for Sv39 {}

    impl Sealed for Sv39Mae {}

    impl Sealed for Ia32e {}

    impl Sealed for Vtd {}

    impl Sealed for AmdVi {}
}

/// Which half of the address space a set of tables serves: the low half (user) or the high half
/// (kernel). The bit boundary between them is per-format ([`PageFormat::SPLIT_SHIFT`]); this enum is
/// just the marker, and the format supplies the geometry via [`PageFormat::is_in_half`] and
/// [`PageFormat::half_base`].
///
/// **The top bits of a virtual address are not translated**: they select which set of tables to
/// use (aarch64 `TTBR0`/`TTBR1`; on RISC-V one `satp` per space, the sign-extended top bit telling
/// the halves apart; on x86 one `CR3` per space, with the sign-extended bit 47 telling the halves
/// apart), and the index comes from the lower bits identically for both halves. A
/// higher-half kernel is a separate set of tables.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Half {
    /// The low half: user space.
    Low,
    /// The high half: the kernel.
    High,
}

/// **The user virtual-address gate: may a user process ask for a mapping at `virtual_address` at all?**
///
/// True exactly when `virtual_address` is page-aligned, in the low half for format `F` and below
/// its [`LOW_HALF_MAPPING_END`](PageFormat::LOW_HALF_MAPPING_END), so an admitted request walks
/// only the process's own tables (the halves are proved disjoint per format) and never maps a page
/// the format keeps empty. The system call layer runs it before a page is retyped for a user `MAP`
/// request.
///
/// # Examples
///
/// A conjunction: the aligned high-half address is what tells `&&` from `||`.
///
/// ```
/// use memory_address_kinds::VirtualCpuAddress;
/// use page_tables::{Aarch64, PAGE_SIZE, is_user_page_virtual_address};
///
/// let at = VirtualCpuAddress::new;
/// assert!(is_user_page_virtual_address::<Aarch64>(at(0x40_0000)));
/// assert!(!is_user_page_virtual_address::<Aarch64>(at(0x40_0001))); // not page-aligned
/// assert!(!is_user_page_virtual_address::<Aarch64>(at(0xffff_0000_0000_0000))); // aligned, and the kernel's half
/// assert_eq!(PAGE_SIZE, 4096);
/// ```
///
/// Name: ratified 2026-11-20 (UTC).
pub fn is_user_page_virtual_address<F: PageFormat>(virtual_address: VirtualCpuAddress) -> bool {
    let virtual_address = virtual_address.get();
    F::is_in_half(Half::Low, virtual_address)
        && virtual_address.is_multiple_of(PAGE_SIZE)
        && virtual_address < F::LOW_HALF_MAPPING_END
}

/// **The seam between the shared walk and a hardware page-table format.**
///
/// [`Mapper`] descends the levels, allocates intermediate tables, and writes a leaf, using nothing
/// architecture-specific except what a format supplies here: how many levels, where the halves
/// split, and the four bit operations (is-present, extract-address, encode-a-table-pointer,
/// encode-and-decode-a-leaf). Every format here is 512-entry / 4 KiB / 4 KiB, so [`ENTRIES`] and
/// [`PAGE_SIZE`] are shared and not part of the trait.
///
/// **The trait is sealed**: only this crate's six formats implement it, so a new format is added
/// inside this crate and no outside type can implement [`PageFormat`].
#[doc = include_str!("page_format/sealed.md")]
pub trait PageFormat: private::Sealed {
    /// Translation levels. aarch64: 4. Sv39: 3. `Ia32e`, `Vtd` and `AmdVi`: 4.
    ///
    /// # Examples
    ///
    /// ```
    /// use page_tables::{Aarch64, Ia32e, PageFormat, Sv39};
    ///
    /// assert_eq!(Aarch64::LEVELS, 4);
    /// assert_eq!(Sv39::LEVELS, 3);
    /// assert_eq!(Ia32e::LEVELS, 4);
    /// ```
    const LEVELS: usize;

    /// The bit position that splits the low (user) half from the high (kernel) half. aarch64: 48
    /// (bits 63:48 select the half). Sv39: 38 (bits 63:38, the sign-extended top virtual-address bit and above). `Ia32e`: 47 (bit 47 sign-extended
    /// through bit 63). `Vtd` and `AmdVi`: 48 as a ceiling with no high half; every address below
    /// 256 TiB is the low half.
    ///
    /// # Examples
    ///
    /// ```
    /// use page_tables::{Aarch64, Ia32e, PageFormat, Sv39};
    ///
    /// assert_eq!(Aarch64::SPLIT_SHIFT, 48);
    /// assert_eq!(Sv39::SPLIT_SHIFT, 38);
    /// assert_eq!(Ia32e::SPLIT_SHIFT, 47);
    /// ```
    const SPLIT_SHIFT: u32;

    /// **The first low-half address no mapping may reach**: a leaf in the low half must end at or
    /// below it. `1 << SPLIT_SHIFT`, the whole half, for every format but `Ia32e`, which stops one
    /// page short of it. Required, with no default, so a new format states its own.
    ///
    /// `Ia32e` keeps the top page of the user half unmapped because an instruction there could end
    /// at the canonical edge: a `syscall` in its last two bytes saves a non-canonical return
    /// address, and a non-maskable interrupt (NMI) or a trap taken after its last instruction pushes one. A ring-3 return
    /// to such an address raises `#GP` in ring 0, the hazard behind the Common Vulnerabilities and Exposures (CVE) entry CVE-2012-0217. Linux leaves the
    /// same page unmapped (`TASK_SIZE_MAX`), for this and for an AMD erratum in code run from the
    /// highest canonical page. The other formats return to user mode at any address without a
    /// fault in the kernel.
    ///
    /// # Examples
    ///
    /// ```
    /// use page_tables::{Aarch64, Ia32e, PageFormat, PAGE_SIZE};
    ///
    /// assert_eq!(Aarch64::LOW_HALF_MAPPING_END, 1 << 48);
    /// assert_eq!(Ia32e::LOW_HALF_MAPPING_END, (1 << 47) - PAGE_SIZE);
    /// ```
    ///
    /// Name: provisional, minted 2026-12-08 (UTC).
    const LOW_HALF_MAPPING_END: u64;

    /// **The physical address bits this format can encode**: a bit outside this mask is one the
    /// format has no field for. aarch64: bits `[47:12]`; `Sv39` and `Sv39Mae`: bits `[55:12]`;
    /// `Ia32e`, `Vtd` and `AmdVi`: bits `[51:12]`. A physical address or allocator frame with a bit
    /// outside `F::PHYSICAL_ADDRESS_MASK` is refused with [`Error::PhysicalAddressOutOfRange`]
    /// before it is encoded or dereferenced. The mask test also fails for an unaligned address,
    /// because bits `[11:0]` are clear, so a caller tests alignment first.
    ///
    /// # Examples
    ///
    /// ```
    /// use page_tables::{Aarch64, Ia32e, PageFormat, Sv39};
    ///
    /// assert_eq!(Aarch64::PHYSICAL_ADDRESS_MASK, 0x0000_ffff_ffff_f000);
    /// assert_eq!(Sv39::PHYSICAL_ADDRESS_MASK, 0x00ff_ffff_ffff_f000);
    /// assert_eq!(Ia32e::PHYSICAL_ADDRESS_MASK, 0x000f_ffff_ffff_f000);
    /// ```
    ///
    /// Name: provisional, minted 2026-12-30 (UTC).
    const PHYSICAL_ADDRESS_MASK: u64;

    /// Is this entry present (valid)?
    ///
    /// # Examples
    ///
    /// ```
    /// use memory_address_kinds::PhysicalMemoryAddress;
    /// use page_tables::{Aarch64, Flags, PageFormat};
    ///
    /// let leaf = Aarch64::leaf_entry(PhysicalMemoryAddress::new(0x4000_0000), Flags::user_code());
    /// assert!(Aarch64::is_present(leaf));
    /// assert!(!Aarch64::is_present(0));
    /// ```
    fn is_present(entry: u64) -> bool;

    /// The physical address a table-pointer or leaf entry refers to.
    ///
    /// # Examples
    ///
    /// ```
    /// use memory_address_kinds::PhysicalMemoryAddress;
    /// use page_tables::{Aarch64, Flags, PageFormat};
    ///
    /// let frame = PhysicalMemoryAddress::new(0x4000_0000);
    /// let leaf = Aarch64::leaf_entry(frame, Flags::user_code());
    /// assert_eq!(Aarch64::entry_physical_address(leaf), frame);
    /// ```
    fn entry_physical_address(entry: u64) -> PhysicalMemoryAddress;

    /// Encode an intermediate entry pointing at `physical_address` (a next-level table). No permissions: a leaf
    /// is the single source of truth for access rights, so intermediate entries carry none.
    ///
    /// `level` is the level of the table this entry is written INTO, counted the way
    /// [`index`](Self::index) counts it (0 = the top), so the table `physical_address` names is at `level + 1`.
    /// Only AMD-Vi reads it: its `NextLevel` field must name the level of the table it points at,
    /// and a wrong value is a skipped level. Required, for the reason
    /// [`block_entry`](Self::block_entry) gives.
    ///
    /// # Examples
    ///
    /// ```
    /// use memory_address_kinds::PhysicalMemoryAddress;
    /// use page_tables::{Aarch64, PageFormat};
    ///
    /// let frame = PhysicalMemoryAddress::new(0x4000_0000);
    /// let entry = Aarch64::table_entry(frame, 0);
    /// assert!(Aarch64::is_present(entry));
    /// assert_eq!(Aarch64::entry_physical_address(entry), frame);
    /// ```
    fn table_entry(physical_address: PhysicalMemoryAddress, level: usize) -> u64;

    /// Encode a leaf entry mapping physical `physical_address` with `flags`.
    ///
    /// # Examples
    ///
    /// ```
    /// use memory_address_kinds::PhysicalMemoryAddress;
    /// use page_tables::{Aarch64, Flags, PageFormat};
    ///
    /// let frame = PhysicalMemoryAddress::new(0x4000_0000);
    /// let leaf = Aarch64::leaf_entry(frame, Flags::user_code());
    /// assert_eq!(Aarch64::entry_physical_address(leaf), frame);
    /// assert_eq!(Aarch64::leaf_flags(leaf), Flags::user_code());
    /// ```
    fn leaf_entry(physical_address: PhysicalMemoryAddress, flags: Flags) -> u64;

    /// Decode a leaf entry's permission/attribute bits back into portable [`Flags`]. Works on a
    /// block as well as a page: every format keeps its permission bits in the same positions at
    /// every level.
    ///
    /// # Examples
    ///
    /// ```
    /// use memory_address_kinds::PhysicalMemoryAddress;
    /// use page_tables::{Aarch64, Flags, PageFormat};
    ///
    /// let leaf = Aarch64::leaf_entry(PhysicalMemoryAddress::new(0x4000_0000), Flags::kernel_data());
    /// assert_eq!(Aarch64::leaf_flags(leaf), Flags::kernel_data());
    /// ```
    fn leaf_flags(entry: u64) -> Flags;

    /// **Encode a block**: a leaf at the level `size` names (one level up for 2 MiB, two for
    /// 1 GiB), mapping the naturally aligned span at `physical_address` with `flags`. `None` when this format has
    /// no leaf of that size, which is how a format declines rather than being encoded incorrectly.
    ///
    /// Given [`PageSize::FourKibibytes`] this is [`leaf_entry`](Self::leaf_entry). Required, with no
    /// default: `None` would let a new format silently decline blocks, and reusing `leaf_entry`
    /// would write a table pointer on aarch64 (`0b11` at L2 is a table; a block is `0b01`).
    ///
    /// # Examples
    ///
    /// ```
    /// use memory_address_kinds::PhysicalMemoryAddress;
    /// use page_tables::{Aarch64, Flags, PageFormat, PageSize, Vtd};
    ///
    /// let frame = PhysicalMemoryAddress::new(0x8000_0000);
    /// let block = Aarch64::block_entry(frame, Flags::user_data(), PageSize::TwoMebibytes).unwrap();
    /// assert!(Aarch64::is_block(block));
    /// assert_eq!(Aarch64::leaf_flags(block), Flags::user_data());
    /// assert_eq!(Vtd::block_entry(frame, Flags::user_data(), PageSize::TwoMebibytes), None);
    /// ```
    fn block_entry(
        physical_address: PhysicalMemoryAddress,
        flags: Flags,
        size: PageSize,
    ) -> Option<u64>;

    /// **Is this present entry, found above the bottom level, a block rather than a table
    /// pointer?** Only ever asked of an entry above the bottom level: at the bottom every present
    /// entry is a page, and on x86 the bit this reads there means something else entirely (PAT).
    ///
    /// # Examples
    ///
    /// ```
    /// use memory_address_kinds::PhysicalMemoryAddress;
    /// use page_tables::{Aarch64, Flags, PageFormat, PageSize};
    ///
    /// let frame = PhysicalMemoryAddress::new(0x8000_0000);
    /// let block = Aarch64::block_entry(frame, Flags::user_data(), PageSize::TwoMebibytes).unwrap();
    /// let table = Aarch64::table_entry(frame, 0);
    /// assert!(Aarch64::is_block(block));
    /// assert!(!Aarch64::is_block(table));
    /// ```
    fn is_block(entry: u64) -> bool;

    /// Which 9-bit slice of `virtual_address` selects an entry at `level` (0 = the top level).
    /// It reads the bits of a virtual address of either kind. The top level
    /// covers the highest translated bits; each lower level shifts down by 9. Derived from
    /// [`LEVELS`](Self::LEVELS) so it is right for both a 4- and a 3-level walk.
    ///
    /// # Panics
    ///
    /// Panics in a debug build when `level` is at or above [`Self::LEVELS`].
    ///
    /// # Examples
    ///
    /// ```
    /// use page_tables::{Aarch64, PageFormat};
    ///
    /// assert_eq!(Aarch64::index(0x0000_0080_0000_0000, 0), 1);
    /// assert_eq!(Aarch64::index(0x40_1000, 3), 1);
    /// ```
    fn index(virtual_address: u64, level: usize) -> usize {
        let shift = 9 * (Self::LEVELS - 1 - level) as u32 + 12;
        ((virtual_address >> shift) & 0x1ff) as usize
    }

    /// Does `virtual_address` lie in `half` for this format? The top bits (above [`SPLIT_SHIFT`](Self::SPLIT_SHIFT))
    /// must be all-zero for the low half or all-one for the high half; anything between is
    /// non-canonical and faults. It reads the bits of a virtual address of either kind. `Vtd` and
    /// `AmdVi` override this to admit only the low half.
    ///
    /// # Examples
    ///
    /// ```
    /// use page_tables::{Aarch64, Half, PageFormat};
    ///
    /// assert!(Aarch64::is_in_half(Half::Low, 0x40_0000));
    /// assert!(Aarch64::is_in_half(Half::High, 0xffff_0000_0000_0000));
    /// assert!(!Aarch64::is_in_half(Half::Low, 0xffff_0000_0000_0000));
    /// ```
    fn is_in_half(half: Half, virtual_address: u64) -> bool {
        let top = virtual_address >> Self::SPLIT_SHIFT;
        match half {
            Half::Low => top == 0,
            Half::High => top == (u64::MAX >> Self::SPLIT_SHIFT),
        }
    }

    /// The base virtual address of `half` (0 for the low half; the sign-extended high base for the
    /// high half). Exists to make a reader's mental model explicit; the walk does not use it. The
    /// value for `Half::High` contains no address for `Vtd` and `AmdVi`, whose `is_in_half` admits
    /// only the low half.
    ///
    /// # Examples
    ///
    /// ```
    /// use page_tables::{Aarch64, Half, PageFormat};
    ///
    /// assert_eq!(Aarch64::half_base(Half::Low), 0);
    /// assert_eq!(Aarch64::half_base(Half::High), 0xffff_0000_0000_0000);
    /// ```
    fn half_base(half: Half) -> u64 {
        match half {
            Half::Low => 0,
            Half::High => (u64::MAX >> Self::SPLIT_SHIFT) << Self::SPLIT_SHIFT,
        }
    }
}

/// **Which half an address belongs to, or that it belongs to neither**: answers
/// [`Error::WrongHalf`] when `virtual_address` is in the other half and [`Error::NotCanonical`]
/// when it is canonical to neither half.
pub(crate) fn check_half<F: PageFormat>(half: Half, virtual_address: u64) -> Result<(), Error> {
    if F::is_in_half(half, virtual_address) {
        Ok(())
    } else if F::is_in_half(
        match half {
            Half::Low => Half::High,
            Half::High => Half::Low,
        },
        virtual_address,
    ) {
        Err(Error::WrongHalf)
    } else {
        Err(Error::NotCanonical)
    }
}
