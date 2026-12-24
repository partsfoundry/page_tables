# Which virtual address

The fourth parameter says which kind of address the tables translate. The default,
`VirtualCpuAddress`, is a CPU's address space. A device's domain, the tables that an
input-output memory management unit (IOMMU) walks, names `VirtualDeviceAddress`. A mapper of one
kind refuses an address of the other.

A device's domain maps the address that the device emits:

```
use memory_address_kinds::{PhysicalMemoryAddress, VirtualCpuAddress, VirtualDeviceAddress};
use page_tables::{Aarch64, Flags, MapError, Mapper, PageTable};

fn grant<A, P>(
    m: &mut Mapper<A, P, Aarch64, VirtualDeviceAddress>,
    address: VirtualDeviceAddress,
    page: PhysicalMemoryAddress,
) -> Result<(), MapError>
where
    A: FnMut() -> Option<PhysicalMemoryAddress>,
    P: Fn(PhysicalMemoryAddress) -> *mut PageTable,
{
    m.map(address, page, Flags::user_data())
}
```

The same function with a CPU's address does not compile:

```compile_fail,E0308
use memory_address_kinds::{PhysicalMemoryAddress, VirtualCpuAddress, VirtualDeviceAddress};
use page_tables::{Aarch64, Flags, MapError, Mapper, PageTable};

fn grant<A, P>(
    m: &mut Mapper<A, P, Aarch64, VirtualDeviceAddress>,
    address: VirtualCpuAddress,
    page: PhysicalMemoryAddress,
) -> Result<(), MapError>
where
    A: FnMut() -> Option<PhysicalMemoryAddress>,
    P: Fn(PhysicalMemoryAddress) -> *mut PageTable,
{
    m.map(address, page, Flags::user_data())
}
```
