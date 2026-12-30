# Examples

Map one page, then translate a mapped and an unmapped address:

```rust
use std::cell::RefCell;

use memory_address_kinds::{PhysicalMemoryAddress, VirtualCpuAddress};
use page_tables::{Aarch64, Flags, Half, Mapper, PageTable};

fn main() -> Result<(), page_tables::Error> {
    let tables: RefCell<Vec<Box<PageTable>>> = RefCell::new(Vec::new());
    let new_table = || {
        let table = Box::new(PageTable::new());
        let physical_address = PhysicalMemoryAddress::new(&*table as *const PageTable as u64);
        tables.borrow_mut().push(table);
        physical_address
    };
    let root = new_table();
    let to_pointer = (|physical_address: PhysicalMemoryAddress| {
        physical_address.get() as *mut PageTable
    }) as fn(PhysicalMemoryAddress) -> *mut PageTable;
    // SAFETY: `root` is a fresh, zeroed, 4 KiB-aligned table, and every address the allocator
    // returns has the same property; the transform maps each "physical" address to its host table.
    let mut mapper: Mapper<_, fn(PhysicalMemoryAddress) -> *mut PageTable, Aarch64> =
        unsafe { Mapper::new(root, Half::Low, || Some(new_table()), to_pointer) };
    let page = VirtualCpuAddress::new(0x40_0000);
    let frame = PhysicalMemoryAddress::new(0x4000_0000);
    mapper.map(page, frame, Flags::user_code())?;
    assert_eq!(
        mapper.translate(page),
        Some((frame, Flags::user_code())),
    );
    assert_eq!(mapper.translate(VirtualCpuAddress::new(0x40_1000)), None);
    Ok(())
}
```
