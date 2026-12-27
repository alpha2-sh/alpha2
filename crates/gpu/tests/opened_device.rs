//! A device request that asks an opener for the device first.
#![cfg(not(target_arch = "wasm32"))]

use alpha2_gpu::{AcceptedDevice, GpuContext, OpenedDevice, ProductRequest};

fn refuse(
    _: &wgpu::Adapter,
    descriptor: &wgpu::DeviceDescriptor<'_>,
) -> Result<(OpenedDevice, ()), wgpu::Features> {
    Err(descriptor.required_features)
}

fn assert_plain(opened: &AcceptedDevice<(), wgpu::Features>, plain: &GpuContext) {
    assert!(opened.accepted.is_none());
    let name = plain.capabilities().adapter_name.clone();
    assert_eq!(opened.refusals.0, [(name, plain.device().features())]);
    assert_eq!(
        opened.context.capabilities().adapter_name,
        plain.capabilities().adapter_name
    );
    assert_eq!(
        opened.context.device().features(),
        plain.device().features()
    );
}

#[test]
fn an_opener_that_refuses_leaves_the_plain_device() {
    let plain = pollster::block_on(GpuContext::request_product()).expect("a GPU device");
    let request = ProductRequest::default();
    let request = GpuContext::request_product_opened(&request, refuse);
    assert_plain(&pollster::block_on(request).expect("a GPU device"), &plain);

    let instance = alpha2_gpu::new_instance(alpha2_gpu::product_backends()[0]);
    let plain = pollster::block_on(GpuContext::request_compatible(&instance, None));
    let request = GpuContext::request_compatible_opened(&instance, None, refuse);
    assert_plain(
        &pollster::block_on(request).expect("a GPU device"),
        &plain.expect("a GPU device"),
    );
}
