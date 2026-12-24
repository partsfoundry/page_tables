# Changelog

Dates are UTC. One line per release, what changed and why, so a reader of the diff has the
sentence beside it.

## Unreleased

- First version.
- Every physical address is a `memory_address_kinds::PhysicalMemoryAddress` in place of a `u64`, so
  that a virtual address cannot take its place in `map`. A caller wraps with
  `PhysicalMemoryAddress::new` and unwraps with `get`. `WalkStep` no longer implements `Default`.
  The crate now depends on `memory_address_kinds`.

## BUGS

- The template's lag check guards the CI pin, not this file; a change that matters to a user of
  the crate belongs in a release line here.
