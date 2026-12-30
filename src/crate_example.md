# Examples

```rust
use std::cell::RefCell;

use memory_address_kinds::{PhysicalMemoryAddress, VirtualCpuAddress};
use page_tables::{Aarch64, Flags, Half, Mapper, PageTable};

fn main() -> Result<(), page_tables::Error> {
    // The caller's frames. A host allocation stands in for a physical frame, and keeping the boxes
    // here keeps them alive for as long as the mapper borrows them.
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
    // SAFETY: `root` is a fresh, zeroed, 4 KiB-aligned table. Every address this allocator returns
    // has the same property, and the transform maps a "physical" address to the host table it names.
    // Nothing else reads or writes the tables while the mapper is in use.
    let mut mapper: Mapper<_, fn(PhysicalMemoryAddress) -> *mut PageTable, Aarch64> =
        unsafe { Mapper::new(root, Half::Low, || Some(new_table()), to_pointer) };

    // Map a user code page, then ask the tables what the hardware would.
    let frame_address = PhysicalMemoryAddress::new(0x8000_0000);
    let page_address = VirtualCpuAddress::new(0x40_0000);
    mapper.map(page_address, frame_address, Flags::user_code())?;
    assert_eq!(
        mapper.translate(page_address),
        Some((frame_address, Flags::user_code())),
    );

    // unmap hands back the frame and an obligation the type system will not let you drop.
    let (frame, flush) = mapper.unmap(page_address)?;
    assert_eq!(frame.get(), 0x8000_0000);
    flush.flush(|virtual_address| assert_eq!(virtual_address, page_address));
    assert_eq!(mapper.translate(page_address), None);
    Ok(())
}
```
