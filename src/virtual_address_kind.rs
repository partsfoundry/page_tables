//! **Which kind of virtual address a mapper takes**: the CPU's, or the one a device emits.

use memory_address_kinds::{VirtualCpuAddress, VirtualDeviceAddress};

mod private {
    /// Only this module's parent names it, so no other crate can add a kind.
    pub trait Sealed {}
}

/// The kind of virtual address a [`Mapper`](crate::Mapper) takes: [`VirtualCpuAddress`] or
/// [`VirtualDeviceAddress`]. No other type implements it, so neither a `u64` nor a
/// [`PhysicalMemoryAddress`](memory_address_kinds::PhysicalMemoryAddress) can be the kind.
///
/// Name: provisional, minted 2026-12-24 (UTC).
pub trait VirtualAddressKind: Copy + private::Sealed {
    /// Wraps `virtual_address` as this kind, unchecked.
    fn new(virtual_address: u64) -> Self;

    /// The address as a bare `u64`.
    fn get(self) -> u64;
}

impl private::Sealed for VirtualCpuAddress {}

impl VirtualAddressKind for VirtualCpuAddress {
    fn new(virtual_address: u64) -> Self {
        VirtualCpuAddress::new(virtual_address)
    }

    fn get(self) -> u64 {
        VirtualCpuAddress::get(self)
    }
}

impl private::Sealed for VirtualDeviceAddress {}

impl VirtualAddressKind for VirtualDeviceAddress {
    fn new(virtual_address: u64) -> Self {
        VirtualDeviceAddress::new(virtual_address)
    }

    fn get(self) -> u64 {
        VirtualDeviceAddress::get(self)
    }
}
