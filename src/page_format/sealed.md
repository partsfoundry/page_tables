# Sealed

`PageFormat` is sealed: only this crate's six formats implement it, so a new format is added inside
this crate and an outside type cannot implement the trait. An outside type that implements every
required item still fails to compile, because it cannot name or implement the private supertrait.

```compile_fail,E0277
use memory_address_kinds::PhysicalMemoryAddress;
use page_tables::{Flags, PageFormat, PageSize};

struct MyFormat;

impl PageFormat for MyFormat {
    const LEVELS: usize = 3;
    const SPLIT_SHIFT: u32 = 38;
    const LOW_HALF_MAPPING_END: u64 = 1 << 38;
    const PHYSICAL_ADDRESS_MASK: u64 = 0x000f_ffff_ffff_f000;

    fn is_present(_entry: u64) -> bool {
        false
    }

    fn entry_physical_address(_entry: u64) -> PhysicalMemoryAddress {
        PhysicalMemoryAddress::new(0)
    }

    fn table_entry(_physical_address: PhysicalMemoryAddress, _level: usize) -> u64 {
        0
    }

    fn leaf_entry(_physical_address: PhysicalMemoryAddress, _flags: Flags) -> u64 {
        0
    }

    fn leaf_flags(_entry: u64) -> Flags {
        Flags::kernel_read_only_data()
    }

    fn block_entry(
        _physical_address: PhysicalMemoryAddress,
        _flags: Flags,
        _size: PageSize,
    ) -> Option<u64> {
        None
    }

    fn is_block(_entry: u64) -> bool {
        false
    }
}
```
