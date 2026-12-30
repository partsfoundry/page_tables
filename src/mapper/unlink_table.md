# Examples

Cut the leaf table out of the walk:

```rust
use std::cell::RefCell;

use memory_address_kinds::{PhysicalMemoryAddress, VirtualCpuAddress};
use page_tables::{Aarch64, Flags, Half, Mapper, PageTable};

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
    let page = VirtualCpuAddress::new(0x40_0000);
    mapper.map(page, PhysicalMemoryAddress::new(0x4000_0000), Flags::user_code())?;
    let table = mapper.walk(page, |_| true).steps()[3].table();
    let Some((base, span, flush)) = mapper.unlink_table(page, table) else {
        panic!("the walk passes through the leaf table");
    };
    assert_eq!(base, page);
    assert_eq!(span, 2 * 1024 * 1024);
    flush.flush(|virtual_address| assert_eq!(virtual_address, page));
    assert_eq!(mapper.translate(page), None);
    Ok(())
}
```
