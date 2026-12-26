/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! A hardware display adapter for ANGLE on Windows systems.

use super::device::VendorPreference;
use crate::Error;

use std::cell::RefCell;
use windows::core::Interface;
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE, D3D_DRIVER_TYPE_UNKNOWN};
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIAdapter, IDXGIFactory1};

thread_local! {
    static DXGI_FACTORY: RefCell<Option<IDXGIFactory1>> = RefCell::new(None);
}

/// An implementation of [`crate::Adapter`] for ANGLE on Windows.
#[derive(Debug, Clone)]
pub struct AngleAdapter {
    pub(crate) dxgi_adapter: IDXGIAdapter,
    pub(crate) d3d_driver_type: D3D_DRIVER_TYPE,
}

unsafe impl Send for AngleAdapter {}

impl AngleAdapter {
    pub(crate) fn new(
        d3d_driver_type: D3D_DRIVER_TYPE,
        vendor_preference: VendorPreference,
    ) -> Result<Self, Error> {
        unsafe {
            let dxgi_factory = DXGI_FACTORY.with(|dxgi_factory_slot| {
                let mut dxgi_factory_slot = dxgi_factory_slot.borrow_mut();
                if dxgi_factory_slot.is_none() {
                    let dxgi_factory: IDXGIFactory1 =
                        CreateDXGIFactory1().map_err(|_| Error::Failed)?;
                    *dxgi_factory_slot = Some(dxgi_factory);
                }
                Ok((*dxgi_factory_slot).clone().unwrap())
            })?;

            // Find the first adapter that matches the vendor preference.
            let mut adapter_index = 0;
            while let Ok(dxgi_adapter_1) = dxgi_factory.EnumAdapters1(adapter_index) {
                let adapter_desc = dxgi_adapter_1.GetDesc1().unwrap();

                let choose_this = match vendor_preference {
                    VendorPreference::Prefer(vendor_id) => vendor_id == adapter_desc.VendorId,
                    VendorPreference::Avoid(vendor_id) => vendor_id != adapter_desc.VendorId,
                };
                if choose_this {
                    return Ok(Self {
                        dxgi_adapter: dxgi_adapter_1.cast().unwrap(),
                        d3d_driver_type,
                    });
                }

                adapter_index += 1;
            }

            // Fallback: Go with the first adapter.
            let dxgi_adapter_1 = dxgi_factory
                .EnumAdapters1(0)
                .map_err(|_| Error::NoAdapterFound)?;

            Ok(Self {
                dxgi_adapter: dxgi_adapter_1.cast().unwrap(),
                d3d_driver_type,
            })
        }
    }

    /// Create an Adapter instance wrapping an existing DXGI adapter.
    pub fn from_dxgi_adapter(adapter: IDXGIAdapter) -> Self {
        Self {
            dxgi_adapter: adapter,
            d3d_driver_type: D3D_DRIVER_TYPE_UNKNOWN,
        }
    }
}
