# Examples

Real aarch64 tables in host memory; the pointer arithmetic is the kernel's:

```rust
use std::cell::RefCell;

use memory_address_kinds::{PhysicalMemoryAddress, VirtualCpuAddress};
use page_tables::{Aarch64, Error, Flags, Half, Mapper, PageTable};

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
    let (frame, page) = (PhysicalMemoryAddress::new, VirtualCpuAddress::new);
    // A user text page. There is no writable-and-executable constructor to pass here at all.
    mapper.map(page(0x40_0000), frame(0x4000_0000), Flags::user_code())?;
    assert_eq!(
        mapper.translate(page(0x40_0000)),
        Some((frame(0x4000_0000), Flags::user_code())),
    );

    // Overwriting a live mapping would go valid to valid and leak the old frame: refused.
    assert_eq!(
        mapper.map(page(0x40_0000), frame(0x5000_0000), Flags::user_data()),
        Err(Error::AlreadyMapped),
    );
    // A kernel address in user tables is a mapping the CPU would never consult.
    assert_eq!(
        mapper.map(page(0xffff_0000_0000_0000), frame(0x4000_0000), Flags::kernel_data()),
        Err(Error::WrongHalf),
    );
    Ok(())
}
```
