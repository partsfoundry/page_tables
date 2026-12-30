# Changelog

Dates are UTC. One line per release, what changed and why, so a reader of the diff has the
sentence beside it.

## Unreleased

- Add worked examples to the crate page and every public entry point, and `# Errors` and `# Panics`
  sections to the fallible functions and panicking methods.
- `Mapper::new`'s safety contract accepts a `root` that already holds tables built under it, and
  says that nothing else in software may write the tables while the mapper is in use, or read them
  while it writes.
- Rename `MapError` to `Error`, which implements `Hash`; `Error`, `WalkEnd`, `NextMapped` and
  `PageSize` are `#[non_exhaustive]`, so a new variant or page size does not break a match.
- Split `Error`'s folded refusals by cause (`VirtualAddressMisaligned`, `PhysicalAddressMisaligned`,
  `SpanLengthMisaligned`, `FrameMisaligned`, `PhysicalRegionOverflow`, `TableInBlockSlot`,
  `NotCanonical`, `MapperHalfNotLow`) and add `WalkEnd::NotCanonical`. `Vtd` and `AmdVi` raise
  their ceiling to 48 bits with no high half, and `next_mapped` names its reserved-page, high-half
  and non-canonical refusals.
- Expose `PageFormat::PHYSICAL_ADDRESS_MASK` and refuse a physical address or allocator frame
  outside it with `Error::PhysicalAddressOutOfRange`. The mapper checks alignment before the mask
  and refuses a run whose last page is outside the mask whole.
- Return `Result<[u64; 4], Error>` from `AmdVi::device_table_entry` and
  `AmdVi::blocked_device_table_entry`, refusing an unaligned root with `PhysicalAddressMisaligned`
  and one with a bit outside the 51:12 field with `PhysicalAddressOutOfRange`.
- The seven compile-time check constants are crate-private and renamed to end in `_DO_NOT_OVERLAP`.
- `DirectMemoryAccessRegion`, `WalkStep` and `PageTable` have private fields with accessors
  (`is_writable` for the `writable` field) and `DirectMemoryAccessRegion::new`.
- Only this crate's six formats implement `PageFormat`, which has a sealed supertrait.
- The six format markers, the value types and `PageTable` and `Walk` gain the common traits.

## 0.1.0-pre.1

- First version.
- Every physical address is a `memory_address_kinds::PhysicalMemoryAddress` in place of a `u64`, so
  that a virtual address cannot take its place in `map`. A caller wraps with
  `PhysicalMemoryAddress::new` and unwraps with `get`. `WalkStep` no longer implements `Default`.
  The crate now depends on `memory_address_kinds`.
- Every virtual address that `Mapper`, `TranslationLookasideBufferFlush` and `NextMapped` take or
  answer has a type in place of a `u64`: `VirtualCpuAddress` by default, or `VirtualDeviceAddress`
  for a device's domain, named as the last type parameter. `is_user_page_virtual_address` takes a
  `VirtualCpuAddress`.

## BUGS

- The template's lag check guards the CI pin, not this file; a change that matters to a user of
  the crate belongs in a release line here.
