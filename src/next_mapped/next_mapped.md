# Examples

```rust
use std::cell::RefCell;

use memory_address_kinds::{PhysicalMemoryAddress, VirtualCpuAddress};
use page_tables::{Aarch64, Flags, Half, Mapper, NextMapped, PageTable};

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
    let mut m: Mapper<_, fn(PhysicalMemoryAddress) -> *mut PageTable, Aarch64> =
        unsafe { Mapper::new(root, Half::Low, || Some(new_table()), to_pointer) };
    let page = VirtualCpuAddress::new;
    m.map(page(0x40_0000), PhysicalMemoryAddress::new(0x4000_0000), Flags::user_code())?;
    assert_eq!(
        m.next_mapped(page(0), 512)?,
        NextMapped::Page { virtual_address: page(0x40_0000), flags: Flags::user_code() },
    );
    // Four reads: down two levels, then two empty 2 MiB slots below the page's table.
    assert_eq!(m.next_mapped(page(0), 4)?, NextMapped::Gap { resume: page(0x40_0000) });
    // Three reads down, then 509 empty slots of the page's own table.
    assert_eq!(m.next_mapped(page(0x40_1000), 512)?, NextMapped::Gap { resume: page(0x5f_e000) });
    Ok(())
}
```
