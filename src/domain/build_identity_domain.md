# Examples

Build a one-page identity domain and read the mapping back:

```rust
use std::cell::RefCell;

use memory_address_kinds::{PhysicalMemoryAddress, VirtualDeviceAddress};
use page_tables::domain::{DirectMemoryAccessRegion, build_identity_domain};
use page_tables::{Aarch64, Flags, Half, Mapper, PageTable, PAGE_SIZE};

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
    let physical = PhysicalMemoryAddress::new(0x2000_0000);
    let regions = [DirectMemoryAccessRegion::new(physical, PAGE_SIZE, true)];
    // SAFETY: `root` and every frame the allocator returns are fresh, zeroed, 4 KiB-aligned host
    // tables, and the transform maps each "physical" address to its host table. Nothing installs
    // `root` anywhere before the build returns.
    unsafe {
        build_identity_domain::<_, _, Aarch64>(root, || Some(new_table()), to_pointer, &regions)?;
    }
    // SAFETY: `root` was zeroed when it was made and has been written only by the build, the same
    // transform reaches every table, and the mapper's allocator is `|| None`.
    let mapper: Mapper<
        _,
        fn(PhysicalMemoryAddress) -> *mut PageTable,
        Aarch64,
        VirtualDeviceAddress,
    > = unsafe { Mapper::new(root, Half::Low, || None, to_pointer) };
    assert_eq!(
        mapper.translate(VirtualDeviceAddress::new(physical.get())),
        Some((physical, Flags::user_data())),
    );
    Ok(())
}
```
