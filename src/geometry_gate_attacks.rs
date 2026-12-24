//! **Host attacks on the geometry gates**: the split-edge sweep the per-format tests do not
//! shape, and the cross-format W^X sweep over every public constructor.

use memory_address_kinds::{PhysicalMemoryAddress, VirtualCpuAddress};

use super::*;

const fn virtual_cpu(value: u64) -> VirtualCpuAddress {
    VirtualCpuAddress::new(value)
}

/// **The user-virtual_address gate is exact at every format's own split, from both sides.**
///
/// The cited test checks one aligned low address, one unaligned one and one kernel-half address
/// per format. This sweeps the boundary itself: the last page of the low half is admitted, the
/// first page of the high half (page-aligned, so alignment alone cannot save the gate) is
/// refused, the unaligned neighbors on both sides are refused, and the all-ones address is
/// refused. A split constant off by one page, or a gate testing `>=` where it means `>`, moves
/// one of these and nothing else.
#[test]
fn the_user_virtual_address_gate_is_exact_at_each_formats_own_split() {
    fn edges<F: PageFormat>() {
        let split = 1u64 << F::SPLIT_SHIFT;
        assert!(
            is_user_page_virtual_address::<F>(virtual_cpu(0)),
            "the null page is low and aligned"
        );
        assert!(is_user_page_virtual_address::<F>(virtual_cpu(PAGE_SIZE)));
        assert!(!is_user_page_virtual_address::<F>(virtual_cpu(1)));
        let end = F::LOW_HALF_MAPPING_END;
        assert!(end <= split && end.is_multiple_of(PAGE_SIZE));
        assert!(
            is_user_page_virtual_address::<F>(virtual_cpu(end - PAGE_SIZE)),
            "the last mappable page of the low half must be admitted",
        );
        assert_eq!(
            is_user_page_virtual_address::<F>(virtual_cpu(split - PAGE_SIZE)),
            end == split,
            "the last page of the low half is admitted exactly when the format maps the whole half",
        );
        assert!(
            !is_user_page_virtual_address::<F>(virtual_cpu(split - 1)),
            "unaligned at the top of the low half"
        );
        assert!(
            !is_user_page_virtual_address::<F>(virtual_cpu(split)),
            "the first page of the high half is page-aligned: only the half test refuses it",
        );
        assert!(!is_user_page_virtual_address::<F>(virtual_cpu(
            split | PAGE_SIZE
        )));
        assert!(!is_user_page_virtual_address::<F>(virtual_cpu(u64::MAX)));
        assert!(
            !is_user_page_virtual_address::<F>(virtual_cpu(0x7fff_ffff_ffff_f000)),
            "a high-ish address with bit 63 clear is not in the low half",
        );
    }
    edges::<Aarch64>();
    edges::<Sv39>();
    edges::<Ia32e>();
    assert_eq!(Aarch64::LOW_HALF_MAPPING_END, 1 << 48);
    assert_eq!(Sv39::LOW_HALF_MAPPING_END, 1 << 38);
    assert_eq!(
        Ia32e::LOW_HALF_MAPPING_END,
        0x7fff_ffff_f000,
        "x86_64 keeps the top page of the user half unmapped, so no ring-3 instruction ends at the canonical edge",
    );
}

/// **No leaf of any format is both writable and executable, over every public constructor.**
///
/// The cited tests assert this per format against that format's own raw bits. This one decodes
/// through `leaf_flags`, the portable read side, so it holds the whole set at once: a
/// constructor or encoder that manufactures the combination in one format only is caught by
/// the same loop. `Vtd` is in the set too, where the claim is vacuous but free: Virtualization
/// Technology (VT-d) has no
/// execute bit to set and the assertion says so.
#[test]
fn no_leaf_of_any_format_is_both_writable_and_executable() {
    fn sweep<F: PageFormat>() {
        for flags in [
            Flags::kernel_code(),
            Flags::kernel_read_only_data(),
            Flags::kernel_data(),
            Flags::device(),
            Flags::write_combining(),
            Flags::user_code(),
            Flags::user_read_only_data(),
            Flags::user_data(),
            Flags::user_device(),
            Flags::user_write_combining(),
        ] {
            let leaf = F::leaf_entry(PhysicalMemoryAddress::new(0x10_0000), flags);
            let decoded = F::leaf_flags(leaf);
            assert!(
                !(decoded.is_writable()
                    && (decoded.is_kernel_executable() || decoded.is_user_executable())),
                "{flags:?} encoded a leaf both writable and executable: {leaf:#x}",
            );
        }
    }
    sweep::<Aarch64>();
    sweep::<Sv39>();
    sweep::<Ia32e>();
    sweep::<Vtd>();
}
