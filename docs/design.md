# How `page_tables` is built

`page_tables` builds page tables for six hardware formats: aarch64, RISC-V Sv39, the T-Head Sv39
variant, x86-64 Intel Architecture (IA) 32-bit extended (`IA-32e`), Virtualization Technology (VT) for Directed I/O (`VT-d`) and Advanced Micro Devices (AMD) I/O virtualization (AMD-Vi). Each format supplies a few encode and decode
operations through `PageFormat`, and the walk that descends the levels, allocates intermediate
tables and writes a leaf exists once, in `Mapper`.

## The shape

Every format uses 512-entry, 4 KiB tables and a 4 KiB base page. A table is exactly one page, so
the frame allocator supplies page tables and nothing else. The same arithmetic gives 2 MiB and
1 GiB leaves one and two levels up, which a direct map of memory wants.

The crate is pure logic, so its host tests build real tables in host memory. A `Box<PageTable>` is
4 KiB-aligned by its type, so its address serves as a pretend physical frame, and the walk reads it
back through the pointer transform the caller supplies.

## x86-64

On aarch64 and Sv39 an intermediate entry carries no rights, and the leaf is the single source of
truth. x86 works the other way. The effective permission is the AND of every level's `U/S` and
`R/W` bits, and `XD` at any level forbids execution. A leaf that says "user, writable" under a
`PML4` entry that says "supervisor, read-only" is supervisor-only and read-only.

So `Ia32e` makes intermediate entries maximally permissive and lets the leaf decide. That gives the
other formats' meaning of a mapping exactly, and the shared walk stays correct without knowing any
of it. The trade is real: the hierarchical bits can revoke a whole subtree in one store, and this
format gives that up for one meaning of "what a mapping grants" across three architectures. A
subtree-revocation optimization would have to bring it back and then explain itself to `translate`,
which reads the leaf alone.

Two leaf facts depend on state outside the tables, and the crate cannot check either:

- Bit 63 means "no execute" only while `IA32_EFER.NXE` is set. With `NXE` clear the hardware treats
  the bit as reserved, and setting it makes the entry fault. The boot code sets `NXE` before it
  builds any table.
- Sv39 refuses a supervisor fetch from a `U` page unconditionally. x86 refuses it only while
  `CR4.SMEP` is set; with `SMEP` clear, a page whose `XD` is clear runs at ring 0 whatever `U/S`
  says. The kernel that owns this crate sets `SMEP` on every core whose `CPUID` offers it, and says
  on the console when one does not.

The type is `Ia32e` because "IA-32e paging" is Intel's own name for the mode, a term a reader
knows from outside this tree.

## VT-d

VT-d's second-level tables have the shape of IA-32e, because the same walking hardware reads both.
The leaf encoding differs, and reusing `Ia32e` would be wrong. Checked against QEMU's
`hw/i386/intel_iommu_internal.h`, a second-level leaf has two meaningful bits, Read and Write. The
hardware reserves bits 2 through 10, and QEMU's model faults on them. `Ia32e` sets `USER_SUPERVISOR`
(bit 2) on a user page and `XD` (bit 63) on a non-executable one, and a domain's `Flags::user_data`
triggers both on every leaf. Every such leaf would be a reserved-bit fault.

VT-d has second-level superpages (bit 7), but whether a unit walks them is `CAP_REG.SLLPS`'s
answer, which the driver that owns the domain does not read. So `Vtd` writes pages only, and bit 7
stays outside the permitted set. A domain is a few granted pages, so blocks win nothing yet.

`SPLIT_SHIFT` is not a VT-d concept, since I/O virtual addresses have no halves: 48 is a ceiling
with no high half, so `is_in_half` admits only the low half and every address below 256 TiB is in
it, which is the whole range four 9-bit levels translate. The address mask is the CPU's bits 51:12,
not the `CAP_REG.MGAW` width the hardware reports.

## AMD-Vi

Every AMD-Vi bit here comes from AMD document 48882 revision 2.62. A directory entry's `NextLevel`
field (bits 11:9) names the level of the table it points at, which lets the hardware skip levels
whose address bits are zero. This format never skips. An entry written at walk level `L` (0 at the
top) names AMD level `LEVELS - 1 - L`, so the top table's entries say 3 and the bottom directory's
say 1. That is why `PageFormat::table_entry` takes the level. A leaf says 0, "the default page size
of this level", which at the bottom is 4 KiB.

`IR` (bit 61) and `IW` (bit 62) combine by AND down the walk and through the device table entry, so
a directory grants both. `FC` (bit 60) makes the input/output memory management unit (IOMMU) clear the
Peripheral Component Interconnect (PCI) No Snoop attribute, so direct memory access (DMA) stays
coherent with the CPU caches whatever the device asks (AMD 48882 section
2.2.3, page table entry bit 60). AMD reserves bit 60 in a directory entry, so only leaves carry
it.

The device table entry lives in this crate rather than in a driver. Its claims are bit positions,
so Kani proves them on any host, where an x86-64 kernel's own proofs compile only on an x86-64
host. Both device-table constructors return a `Result`: an unaligned root is
`Error::PhysicalAddressMisaligned`, and one with a bit outside the 51:12 field is
`Error::PhysicalAddressOutOfRange`, rather than silently masking the root to a different table.

## Reserved bits are spelled as literals

An encoder builds an entry as `(physical_address & mask) | bits`. A check stated through the same
constants, `entry & !(mask | R | W) == 0`, holds for every value those constants take. Widen the
mask over bits 52 to 63 and the encoder and the check move together. The proof stays green while
every device transaction faults on a reserved bit.

So every permitted-bit set (`VTD_PERMITTED_BITS` and the AMD-Vi sets) is a literal. The
architecture chooses the bit positions, and the crate spells them rather than citing itself. The
same holds one level down: a harness reads the address field out of the word by hand, since an
encoder and its own decoder agree even when both shift wrong. A harness makes no assumption on the
physical address, because masking it is the encoder's job, though `Mapper` refuses an address or
allocator frame with a bit outside `PageFormat::PHYSICAL_ADDRESS_MASK` with
`Error::PhysicalAddressOutOfRange` before reaching the encoder. A host test feeds an address with
bits above 51 set, the only input that asks the encoder to mask.

## DMA domains

An input/output memory management unit (IOMMU) confines a device by translating every address it
emits through tables the kernel programs, in the CPU's own format: the System Memory Management
Unit version 3 (SMMUv3) walks the aarch64 format, and the RISC-V IOMMU walks Sv39. So a domain is a
`Mapper` filled with an identity map over the frames the device may reach. The addresses of that
`Mapper` are `VirtualDeviceAddress` values.

The map is the identity because a userspace driver already puts physical addresses in its
descriptors (its DMA region's frames, and the kernel's shadow page). Behind an IOMMU the device
emits those numbers as I/O virtual addresses (IOVAs), and each translates to the same physical
address. The driver's interface does not change. An address it was never granted has no mapping, so
the IOMMU faults.

A single-stage RISC-V IOMMU translation faults on a leaf whose `U` bit is clear. So a domain leaf is
`Flags::user_data`, or `Flags::user_read_only_data` for a region the device may only read. Each
region says which, so a read-only firmware region stays read-only.

`grant_pages` refuses two grants rather than approximate them. An unaligned base is one, with
`Error::PhysicalAddressMisaligned`: rounding down maps bytes below it, and rounding up shifts the
grant. `Mapper::map` would refuse its first page anyway, but deciding it here makes the refusal
provable. A `base + size` that wraps is the other, with `Error::PhysicalRegionOverflow`, since a
region with no end has no "inside". That closes a proof obligation rather than a reachable bug.
What the check buys is a confinement property that holds for every `DirectMemoryAccessRegion`
value, so no new caller has to re-derive it. The builder maps each page at its own address, so
the mapper refuses a granted page above the format's virtual range with `Error::NotCanonical` or
`Error::WrongHalf`, and pages mapped before the refusal stay mapped.

Soundness rests on `grant_pages` flooring the page count, not on `grant_page`'s whole-page test.
Weakening that test to `off >= size` leaves the soundness harness green, and rounding the count up
is what breaks it. The test is defense in depth for a caller passing an index the builder never
would.

### What the proofs cover

Stated over the built tables, "the domain maps exactly the grant" is a build-and-translate round
trip over a symbolic I/O virtual address, and that is more than a bounded solver run should carry.
So the crate decomposes the property. The page set the builder feeds the mapper is loopless
arithmetic, and Kani proves for every region and index that it is:

- sound: every page the builder enumerates lies wholly inside the grant, so no ungranted byte is
  reachable;
- complete: the builder enumerates every whole page of the grant, so confinement does not starve a
  driver;
- injective: no page is enumerated twice, so a build cannot fail `AlreadyMapped` against itself;
- total: the arithmetic never panics or wraps.

The proof is format-independent, so it covers the SMMUv3 and RISC-V IOMMU domains at once. The
remaining link is that `Mapper::map` writes exactly one leaf. The proved walk arithmetic and the
build-and-translate tests on every format underwrite it.

The domain tests choose their own physical addresses in the low half, with host frames behind the
pointer transform. A host allocator's addresses need not lie in the low half, and on aarch64 Linux
they do not. The frame pool owns every frame and frees them on drop, so Miri's leak check stays
meaningful.

## The Nth-allocation sweep

Every `OutOfPageFrames` in `Mapper` fires midway through a mapping, after the mapper has already
taken something: tables for the levels above, or whole leaves before the failing one. `tests/nth_allocation.rs`
reaches each one.

The allocator fails on exactly one call. One failure is stricter than exhaustion, because a mapper
that swallowed the error would succeed on the next call and leave a hole, which exhaustion hides.
After each failure three things hold. No frame leaks, since the mapper owns none and teardown frees
only what the tables reach. The successful run's leaves stay mapped as a prefix, which a caller
can unwind by count. And the error is `OutOfPageFrames`. Empty intermediate tables stay
standing after a failure; they are reachable, so they are not a leak.

## T-Head memory types

Before the ratification of Svpbmt, T-Head put a memory type in page table entry bits 63:60, which
standard Sv39 reserves. With `MAEE` set the core reads them on every leaf. The bits come from T-Head's
`XTheadMae` specification (thead-extension-spec, `xtheadmae.adoc`, version 1.0) and OpenBSD's
riscv64 `include/pte.h`:

| bit | name | meaning |
|---|---|---|
| 63 | `SO` | strongly ordered |
| 62 | C | cacheable |
| 61 | B | bufferable |
| 60 | `SH` | `SH` in OpenBSD, unexpanded; `T`, trustable, in the specification |

Memory carries C, B and `SH`, and a device `SO` and `SH`, as OpenBSD's riscv64 `pmap.c` sets
`pmap_pma` and `pmap_io`; in the specification's table they are cacheable memory and non-bufferable
device. Bit 59 stays clear. The specification lists no memory type with `SO`, C and B all clear, so
plain `Sv39` on that core runs on behavior nobody promised. `Sv39Mae` is a type rather than a
switch inside `Sv39`. A type keeps the crate free of global state, and the boot code checks that
the hart agrees with it.
