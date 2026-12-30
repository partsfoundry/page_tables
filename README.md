# page_tables

[![check](https://github.com/partsfoundry/page_tables/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/partsfoundry/page_tables/actions/workflows/ci.yml?query=branch%3Amain)
[![proofs](https://github.com/partsfoundry/page_tables/actions/workflows/proofs.yml/badge.svg?branch=main)](https://github.com/partsfoundry/page_tables/actions/workflows/proofs.yml?query=branch%3Amain)
[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](https://github.com/partsfoundry/page_tables#license)
[![minimum Rust version](https://img.shields.io/badge/rust-1.88%2B-blue.svg)](https://github.com/partsfoundry/page_tables/blob/main/Cargo.toml)

`page_tables` builds page tables for six hardware formats: aarch64, RISC-V Sv39, the T-Head Sv39
variant, x86-64 Intel Architecture (IA) 32-bit extended (`IA-32e`), Virtualization Technology (VT) for Directed I/O (`VT-d`) and Advanced Micro Devices (AMD) I/O virtualization (AMD-Vi). Each format implements one trait, `PageFormat`,
with its own encode and decode operations, while the walk that descends levels, allocates
intermediate tables and writes a leaf lives once in `Mapper`. The crate is `no_std` and has one
dependency, `memory_address_kinds`, whose `PhysicalMemoryAddress` is the type of every physical
address here, and whose `VirtualCpuAddress` and `VirtualDeviceAddress` are the two kinds of virtual
address a `Mapper` can take. The only dev-dependency is `moho_abi`, for a cross-check test. Its
`unsafe` code is confined to the raw table-pointer dereferences in `Mapper` and the `unsafe` entry
points (`Mapper::new`, `build_identity_domain`, `assume_no_stale_entry`), each with its written
safety contract. Host tests build real tables, and Kani proves the address arithmetic and these
encodings for every input: the aarch64, Sv39 and IA-32e leaf, block and table entries, the VT-d leaf
and table entries, and the AMD-Vi device table entry. No harness names `Sv39Mae` or the AMD-Vi leaf
and directory entries yet.

## What it does

Every format uses 512-entry, 4 KiB tables and a 4 KiB base page, so a table is one frame and the
frame allocator supplies page tables and nothing else. The same geometry gives 2 MiB and 1 GiB
leaves one and two levels up. Each entry is a page table entry (PTE) in the format's own encoding,
and its address field holds a physical page number (PPN).

| format | type | levels | `SPLIT_SHIFT` | leaf sizes | what `leaf_flags` reports |
|---|---|---|---|---|---|
| aarch64 | `Aarch64` | 4 | 48 | 4 KiB, 2 MiB, 1 GiB | write, user, execute for either privilege, global, device; write-combining decodes as device |
| Sv39 | `Sv39` | 3 | 38 | 4 KiB, 2 MiB, 1 GiB | write, user, execute at the privilege the `U` bit names, global, device |
| T-Head Sv39 | `Sv39Mae` | 3 | 38 | 4 KiB, 2 MiB, 1 GiB | the same as `Sv39`; the memory type in bits 63:60 stays outside `Flags` |
| IA-32e | `Ia32e` | 4 | 47 | 4 KiB, 2 MiB, 1 GiB | write, user, execute for either privilege, global, device, write-combining |
| VT-d | `Vtd` | 4 | 48, a ceiling | 4 KiB | write only; read is implied by presence |
| AMD-Vi | `AmdVi` | 4 | 48, a ceiling | 4 KiB | write only; read is granted by every leaf |

- `Mapper` descends the levels, allocates intermediate tables through the caller's allocator, and
  writes leaves. `map` maps one page, `map_block` one block, `map_range` a run of pages and
  `map_span` a run with the largest fitting leaf at each step. `translate` walks the tables the way
  the hardware does, `unmap` clears one leaf, and `unlink_table` cuts an intermediate table out of
  the walk. A mapper is a CPU's unless its fourth type parameter is `VirtualDeviceAddress`.
- `Flags` is the portable statement of what a mapping grants. Every constructor is a named
  combination, and `Flags::makes_writable_executable_pair` reports two mappings whose combination
  would make a frame writable through one and executable through the other. A format translates
  `Flags` to and from its own descriptor bits.
- `Error` says why the mapper refused a mapping. Its variants name an address in the other half or
  canonical to neither half, an unaligned virtual or physical address, and an address or frame
  outside the format's physical address mask. They also name a span length that is not whole
  pages, an unaligned allocator frame, and a region whose end wraps. An occupied slot, a table in
  a block slot and the remaining refusal reasons have their own variants.
  `TranslationLookasideBufferFlush` is the proof
  that a table changed, because the translation lookaside buffer (TLB) may still hold the old
  translation. `unmap` and `unlink_table` return one, and the caller discharges it
  with `.flush(invalidate)` or with the `unsafe` `assume_no_stale_entry`.
- `DirectMemoryAccessRegion` and `build_identity_domain` confine a device. An input/output memory
  management unit (IOMMU) walks the CPU's own format, so a domain is a `Mapper` of
  `VirtualDeviceAddress` holding an identity map in the low half over exactly the frames a device
  may reach. A device's direct memory access (DMA) passes through these tables.
- `Mapper::next_mapped` finds the first mapped page at or above a virtual address within a read
  budget. It is the bound a listing needs to hold a lock for a fixed amount of work.
- `PageTable` is one aligned table of 512 entries. `Half` names the low and high halves, and
  `is_user_page_virtual_address` is the admission gate for a user mapping request.

Two documents go deeper: [`docs/design.md`](docs/design.md) explains how the crate builds its page
tables and why each format differs, and [`docs/blocks.md`](docs/blocks.md) covers the 2 MiB and
1 GiB leaves and their proofs.

## EXAMPLES

The caller owns the frames and supplies the pointer transform. This example builds real tables in
host memory with `Vec<Box<PageTable>>`: a boxed table is 4 KiB-aligned, so its address serves as a
physical address, and the `unsafe` block states that contract.

```rust
use std::cell::RefCell;

use memory_address_kinds::{PhysicalMemoryAddress, VirtualCpuAddress};
use page_tables::{Aarch64, Flags, Half, Mapper, PageTable};

fn main() -> Result<(), page_tables::Error> {
    // The caller's frames. A host allocation stands in for a physical frame, and keeping the boxes
    // here keeps them alive for as long as the mapper borrows them.
    let tables: RefCell<Vec<Box<PageTable>>> = RefCell::new(Vec::new());
    let new_table = || {
        tables.borrow_mut().push(Box::new(PageTable::new()));
        let pointer: *mut PageTable = &mut **tables.borrow_mut().last_mut().unwrap();
        PhysicalMemoryAddress::new(pointer as u64)
    };

    let root = new_table();
    let to_pointer = (|physical_address: PhysicalMemoryAddress| {
        physical_address.get() as *mut PageTable
    }) as fn(PhysicalMemoryAddress) -> *mut PageTable;
    // SAFETY: `root` is a fresh, zeroed, 4 KiB-aligned table. Every address this allocator returns
    // has the same property, and the transform maps a "physical" address to the host table it names.
    // Nothing else reads or writes the tables while the mapper is in use.
    let mut mapper: Mapper<_, fn(PhysicalMemoryAddress) -> *mut PageTable, Aarch64> =
        unsafe { Mapper::new(root, Half::Low, || Some(new_table()), to_pointer) };

    // Map a user code page, then ask the tables what the hardware would.
    let frame_address = PhysicalMemoryAddress::new(0x8000_0000);
    let page_address = VirtualCpuAddress::new(0x40_0000);
    mapper.map(page_address, frame_address, Flags::user_code())?;
    assert_eq!(
        mapper.translate(page_address),
        Some((frame_address, Flags::user_code())),
    );

    // unmap hands back the frame and an obligation the type system will not let you drop.
    let (frame, flush) = mapper.unmap(page_address)?;
    assert_eq!(frame.get(), 0x8000_0000);
    flush.flush(|virtual_address| assert_eq!(virtual_address, page_address));
    assert_eq!(mapper.translate(page_address), None);
    Ok(())
}
```

## What is proven

Every claim below is a Kani harness, and every harness carries a falsification patch that turns it
red: at one of its assertions, or, for the totality claim, at an arithmetic overflow panic. A
patch is a record of the defect, not a suggestion.

- The address arithmetic. For each CPU format, no index leaves its table, the indices and the page
  offset tile the virtual address, distinct pages take distinct paths, and the two halves are
  disjoint. The user gate admits exactly the aligned low half the format maps.
- The encodings. A table entry never reads as a block, a leaf and a block keep the physical
  address and the permissions apart, and no encoded leaf is both writable and executable. The
  harness reads the address field from literals rather than through the crate's own constants.
- The reserved bits. No VT-d entry and no AMD-Vi device table entry sets a bit its hardware
  reserves, for every address, every flags combination and every domain identifier.
- The DMA domain enumeration. For every region and index, the pages a domain maps are sound,
  complete, injective and total: every page lies inside the grant, the builder enumerates every
  whole page, no page repeats and the arithmetic never wraps.
- The listing walk. A call reads at most its budget, and a gap it reports has nothing mapped below
  where it resumes.
- The block choice. `PageSize::largest_fitting` chooses an aligned leaf size inside the span and
  never passes over a fitting larger leaf. The walk that writes the chosen leaf stays tested.

## Using it

The crate keeps `publish = false` in `Cargo.toml`, so crates.io and docs.rs do not serve it. Add
it to a Cargo project by Git:

```toml
[dependencies]
page_tables = { git = "https://github.com/partsfoundry/page_tables", rev = "<full commit hash>" }
memory_address_kinds = { version = "0.1.0-pre.1", git = "https://github.com/partsfoundry/memory_address_kinds", tag = "v0.1.0-pre.1" }
```

The second line gives the types of the addresses that `page_tables` takes and returns:
`PhysicalMemoryAddress`, `VirtualCpuAddress` and `VirtualDeviceAddress`. Name it by `tag`, with the
release tag that `Cargo.toml` names at the `page_tables` commit you pin. Another commit, or the
same one named by its `rev`, gives different `PhysicalMemoryAddress`, `VirtualCpuAddress` and
`VirtualDeviceAddress` types that do not match.

Build its documentation with `cargo doc --no-deps`; the generated page is
`target/doc/page_tables/index.html`.

## Building and testing

Install Rust with the official `rustup` installer at <https://rustup.rs>. Install a C compiler and
linker for the host tests; on Debian or Ubuntu, `apt-get install -y build-essential` installs them.
Then run the tests:

```sh
cargo test
```

Add the three bare-metal targets before their first build, then build the library for each:

```sh
rustup target add aarch64-unknown-none-softfloat riscv64imac-unknown-none-elf x86_64-unknown-none
cargo build --lib --target aarch64-unknown-none-softfloat
cargo build --lib --target riscv64imac-unknown-none-elf
cargo build --lib --target x86_64-unknown-none
```

### Running the proofs

Install Kani 0.68.0, then let it set up its model checker. The setup step downloads a solver, so it
needs network access. On Debian or Ubuntu, `apt-get install -y time` installs `/usr/bin/time` for
the timing step below.

```sh
cargo install --locked kani-verifier --version 0.68.0
cargo kani setup
```

Run one harness by its full path. `--exact` matches the whole path, so a bare name finds nothing.
`cargo kani list` prints every harness's full name.

```sh
cargo kani --harness aarch64::verification::a_table_entry_is_never_a_block --exact
```

A passing run prints warnings that mean nothing here: `use of an unstable feature`, `Found the
following unsupported constructs`, `aborting path on assume(false)`, checks described as
unreachable code, and future-compatibility warnings from Kani or a dependency. The answer is the
last line, `Complete - N successfully verified harnesses, 0 failures, N total.`

On an x86_64 Linux host with Kani 0.68.0, `/usr/bin/time -v cargo kani` at commit `0c0c7e0e975e`
verified all 40 harnesses in 2 minutes 32 seconds of wall time, with a maximum resident set size
of 715,236 KiB (698 MiB). Measure your own wall time and peak with `/usr/bin/time -v cargo kani`.

### Running one falsification patch

A patch weakens the code the harness reads. Apply it, run the harness, and the run must fail.
Restore the source afterwards.

```sh
git apply -p1 falsifications/aarch64.verification.a_table_entry_is_never_a_block.patch
cargo kani --harness aarch64::verification::a_table_entry_is_never_a_block --exact
git apply -R -p1 falsifications/aarch64.verification.a_table_entry_is_never_a_block.patch
```

The failing run ends `VERIFICATION:- FAILED` and names the assertion the patch turned red. Each
Kani patch's prose head carries a `Falsifies` line, a `The defect:` paragraph, an `Expected to
fail:` paragraph and a `Region:` line. `Region:` names the item the weakening lives in and the
SHA-256 (Secure Hash Algorithm 256) digest of the text it replaces. The check holds the hunk to
that text rather than to a line number: it accepts a moved hunk and refuses one whose text changed.
Record a hunk with the `falsify.py` script in the `helpers` directory of
[`partsfoundry/crate-workflows`](https://github.com/partsfoundry/crate-workflows/tree/main/helpers),
never by hand. From that directory, run
`python3 falsify.py --manifest-path <crate>/Cargo.toml --record <module>::<harness>`.

### Replaying the host-test patches

The five host-test patches replay with `git apply -p1` and the test target that owns each test,
run from the crate root. Each `cargo test` command must fail, and its output carries
`test result: FAILED`, with the assertion the patch turned red above it:

```sh
git apply -p1 host-test-falsifications/blocks.the_top_user_page_is_never_mapped_on_ia32e.patch
cargo test --test blocks the_top_user_page_is_never_mapped_on_ia32e
git apply -R -p1 host-test-falsifications/blocks.the_top_user_page_is_never_mapped_on_ia32e.patch

git apply -p1 host-test-falsifications/nth_allocation.a_failed_domain_build_maps_a_prefix.patch
cargo test --test nth_allocation a_failed_domain_build_maps_a_prefix
git apply -R -p1 host-test-falsifications/nth_allocation.a_failed_domain_build_maps_a_prefix.patch

git apply -p1 host-test-falsifications/nth_allocation.a_failed_map_block_leaks_no_table.patch
cargo test --test nth_allocation a_failed_map_block_leaks_no_table
git apply -R -p1 host-test-falsifications/nth_allocation.a_failed_map_block_leaks_no_table.patch

git apply -p1 host-test-falsifications/nth_allocation.a_failed_map_range_leaks_no_table.patch
cargo test --test nth_allocation a_failed_map_range_leaks_no_table
git apply -R -p1 host-test-falsifications/nth_allocation.a_failed_map_range_leaks_no_table.patch

git apply -p1 host-test-falsifications/nth_allocation.a_failed_map_span_maps_a_prefix.patch
cargo test --test nth_allocation a_failed_map_span_maps_a_prefix
git apply -R -p1 host-test-falsifications/nth_allocation.a_failed_map_span_maps_a_prefix.patch
```

## BUGS

- A live mapping cannot change its permissions. Unmap it and map it again, because a valid-to-valid
  store is what the break-before-make rule forbids.
- There is no `unmap_block`. A block comes out only as a whole, or by cutting its intermediate
  table, and there is no range walk or iterator over a mapping.
- An emptied intermediate table stays linked. The mapper does not own frames and cannot free one,
  so `Mapper::next_mapped` reads the empty slots and can report a gap where a pruned tree would
  read nothing.
- This crate never returns `Error::WritableAndExecutable`; a caller that tracks aliases may,
  when a mapping would make a frame writable through one mapping and executable through another.
  `Error::BadRegion` comes from a range or span whose virtual end wraps, and
  `Error::PhysicalRegionOverflow` from the domain builder and a range or span whose physical end
  wraps.
- The IOMMU formats' `SPLIT_SHIFT = 48` is a ceiling with no high half, not a split. Every address
  below 256 TiB is the low half, and an address at or above the ceiling answers `NotCanonical`.
- A physical address or allocator frame with a bit outside the format's `PHYSICAL_ADDRESS_MASK`
  is refused with `Error::PhysicalAddressOutOfRange`. Alignment is checked before the mask, so an
  address that is both unaligned and too wide reports `PhysicalAddressMisaligned`.
- `Ia32e` refuses to map the top page of the low half (`0x0000_7fff_ffff_f000`) with
  `Error::ReservedPage`; the other formats map the whole low half.
- `PageTable::entries()` returns the raw entry words for reading only: the field is private and
  there is no mutable accessor. `Flags` implements `Hash` and does not implement `Ord`.
- Sv39 `SW_DEVICE` is software bookkeeping in a bit the hardware ignores. Svpbmt bits 62:61 are
  future work, and `Sv39Mae` bit 60 is the trustable `T` bit OpenBSD calls `SH`.
- A reader replays the five host-test falsification patches in `host-test-falsifications/` (`blocks.*`
  and `nth_allocation.*`) by hand, as the commands under "Replaying the host-test patches" show: the
  proofs workflow replays Kani harnesses only. Miri reports the host tests' integer-to-pointer casts,
  which are the tests' stand-in for a physical address.

## Minimum Rust version

Rust 1.88. The badge under the title states the same number, and `check` fails when the two
disagree.

```sh
rustup toolchain install 1.88 --profile minimal
rustup target add --toolchain 1.88 aarch64-unknown-none-softfloat
cargo +1.88 test
cargo +1.88 build --lib --target aarch64-unknown-none-softfloat
```

## License

Licensed under either of the MIT license (`LICENSE-MIT`) or the Apache License, Version 2.0
(`LICENSE-APACHE`), at your option.
