//! **Translation lookaside buffer flush: proof that a page table changed and the TLB may now be lying.**

use memory_address_kinds::VirtualCpuAddress;

use crate::VirtualAddressKind;

/// **Translation lookaside buffer flush: proof that a page table changed and the translation
/// lookaside buffer (TLB) may now be lying.**
///
/// A changed mapping that is not invalidated leaves the hardware using the old translation, and
/// memory reads back as the previous owner's data. `unmap` returns this; it is `#[must_use]`, and
/// only [`flush`](Self::flush) or the `unsafe`
/// [`assume_no_stale_entry`](Self::assume_no_stale_entry) discharges it.
/// [`Error::AlreadyMapped`](crate::Error::AlreadyMapped) forces
/// break-before-make. Mapping a page that was invalid returns none, but some hardware may have
/// cached the invalid entry: a RISC-V hart, a RISC-V IOMMU, VT-d with Caching Mode set, and AMD-Vi
/// with `NpCache` set. There the caller of `map` invalidates the pages it mapped. On a RISC-V hart
/// it may instead wait for the page fault and run `sfence.vma` then.
///
/// Name: ratified 2026-11-20 (UTC).
#[must_use = "a page table changed: the TLB MUST be invalidated, or the hardware keeps using the \
              old translation and memory reads back as the previous owner's data"]
#[derive(Debug, PartialEq, Eq, Hash)]
#[doc(alias = "TLB")]
#[doc(alias = "TlbFlush")]
#[doc(alias = "translation lookaside buffer")]
pub struct TranslationLookasideBufferFlush<V = VirtualCpuAddress>
where
    V: VirtualAddressKind,
{
    pub(crate) virtual_address: V,
}

impl<V: VirtualAddressKind> TranslationLookasideBufferFlush<V> {
    /// Discharge the obligation by actually invalidating. The crate emits no instructions, so the
    /// caller supplies the architecture's invalidate (aarch64 `tlbi vaae1is`, RISC-V `sfence.vma`, x86 `invlpg`).
    /// For a device's domain (`V` is `VirtualDeviceAddress`) the caller invalidates the IOMMU's own
    /// TLB, by the IOMMU's command: those instructions are for the CPU's.
    #[doc = include_str!("translation_lookaside_buffer_flush/flush.md")]
    pub fn flush(self, invalidate: impl FnOnce(V)) {
        let virtual_address = self.virtual_address;
        core::mem::forget(self); // discharged: do not run the Drop below
        invalidate(virtual_address);
    }

    /// Discharge the obligation **without** invalidating.
    ///
    /// # Safety
    /// Only sound when the TLB provably cannot hold an entry for this address: e.g. these tables are
    /// not installed anywhere yet, so the hardware has never walked them. If you are wrong, the
    /// failure is a stale translation, and the page tables will look perfectly correct while you
    /// debug it.
    #[doc = include_str!("translation_lookaside_buffer_flush/assume_no_stale_entry.md")]
    pub unsafe fn assume_no_stale_entry(self) {
        core::mem::forget(self);
    }

    /// The virtual address this obligation covers.
    #[doc = include_str!("translation_lookaside_buffer_flush/address.md")]
    pub fn address(&self) -> V {
        self.virtual_address
    }
}

/// **You cannot drop this on the floor.** `#[must_use]` alone warns on `mapper.unmap(virtual_address);` as a
/// statement but says nothing about `let (physical_address, _) = mapper.unmap(virtual_address)?;`, which is exactly the shape
/// the mistake takes. Rust has no linear types, so the only way to make "you must consume this"
/// enforceable is to make *not* consuming it fail loudly. A panic is the right failure: the
/// alternative is a stale TLB entry, memory that reads back as its previous owner's data, in a
/// kernel whose page tables are provably correct in memory.
impl<V: VirtualAddressKind> Drop for TranslationLookasideBufferFlush<V> {
    fn drop(&mut self) {
        panic!(
            "page table changed at {:#x} but the TLB was never invalidated: \
             the hardware is still using the old translation. \
             Call .flush() or (unsafely) .assume_no_stale_entry().",
            self.virtual_address.get()
        );
    }
}
