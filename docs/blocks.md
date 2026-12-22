# Blocks: 2 MiB and 1 GiB leaves

`Mapper::map_span` writes a 4 KiB page, a 2 MiB block or a 1 GiB block, whichever is the largest
that fits at the current step. A direct map built from blocks costs a fraction of the page tables a
direct map of pages does. On a 256 MiB x86-64 machine it is 60 KiB instead of 560 KiB, and at
4 GiB, 64 KiB instead of 8,252 KiB.

The crate pulls the decision that makes a block safe out as loopless arithmetic and proves it for
every input. The walk that writes the chosen leaf stays tested.

## The shape of the proof

| harness | property |
|---|---|
| `verification::a_chosen_leaf_is_aligned_and_inside_the_span` | **soundness**: every leaf size `PageSize::largest_fitting` chooses is aligned at both ends, no larger than the caller allowed, and lies wholly inside what is left of the span, so blocks map no byte the equivalent pages would not |
| `verification::the_chosen_leaf_is_the_largest_that_fits` | **completeness**: no fitting larger leaf is passed over; soundness alone is satisfied by always answering 4 KiB |
| `x86_64` / `aarch64` / `sv39` `::a_block_keeps_address_and_permissions_apart` | each format's block encoding, over every `u64` address and every `Flags` constructor: the address in its architectural field, nothing set below the block's alignment (reserved on x86, `RES0` on aarch64, a misaligned-superpage fault on Sv39), the format's block marker as a literal bit pattern, and the flags round-tripping; on x86 also W^X on the hardware bits |
| `x86_64` / `aarch64` / `sv39` `::a_table_entry_is_never_a_block` | no table pointer ever reads as a block, so the walk never stops at a table or descends into a block |

Every assertion spells its claim in literals. A harness that states its property through the function
under test cannot see that function break, and a check through the encoder's own constants holds
for every value those constants take. A literal is what makes the harness independent of the code
it judges.

## Why loopless arithmetic

`PageSize::largest_fitting` is two `if`s and a mask test, and it proves in 0.05 s. Written as a
loop over the sizes testing alignment with `%`, the model checker was still solving
`the_chosen_leaf_is_the_largest_that_fits` after ten minutes. The harnesses themselves still use
`%` (`is_multiple_of`) in their assumptions and prove in well under a second, which points at the
loop.

The residual is the usual one. The proofs cover the leaf choice and the encodings, not `Mapper`
writing the block into a built table. The host tests in `tests/blocks.rs` exercise that write on
all three CPU formats.
