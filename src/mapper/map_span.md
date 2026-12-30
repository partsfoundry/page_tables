# Examples

Map a 4 MiB span with 2 MiB blocks:

```rust
use std::cell::RefCell;

use memory_address_kinds::{PhysicalMemoryAddress, VirtualCpuAddress};
use page_tables::{Aarch64, Flags, Half, Mapper, PageSize, PageTable};

fn main() -> Result<(), page_tables::Error> {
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
    // SAFETY: `root` is a fresh, zeroed, 4 KiB-aligned table, and every address the allocator
    // returns has the same property; the transform maps each "physical" address to its host table.
    // Nothing else reads or writes the tables while the mapper is in use.
    let mut mapper: Mapper<_, fn(PhysicalMemoryAddress) -> *mut PageTable, Aarch64> =
        unsafe { Mapper::new(root, Half::Low, || Some(new_table()), to_pointer) };
    let virtual_address = VirtualCpuAddress::new(0x20_0000);
    let physical = PhysicalMemoryAddress::new(0x8000_0000);
    mapper.map_span(
        virtual_address,
        physical,
        4 * 1024 * 1024,
        Flags::user_data(),
        PageSize::TwoMebibytes,
    )?;
    assert_eq!(
        mapper.translate(virtual_address),
        Some((physical, Flags::user_data())),
    );
    assert_eq!(
        mapper.translate(VirtualCpuAddress::new(0x40_0000)),
        Some((
            PhysicalMemoryAddress::new(0x8020_0000),
            Flags::user_data(),
        )),
    );
    Ok(())
}
```
