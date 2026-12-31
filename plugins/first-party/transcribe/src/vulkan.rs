//! Which Vulkan GPU, of those ggml finds, runs a model.

use std::ffi::{CStr, c_char, c_void};
use std::sync::OnceLock;

use whisper_rs::whisper_rs_sys::{
    ggml_backend_dev_count, ggml_backend_dev_description, ggml_backend_dev_get,
    ggml_backend_dev_memory, ggml_backend_dev_type,
    ggml_backend_dev_type_GGML_BACKEND_DEVICE_TYPE_GPU,
    ggml_backend_dev_type_GGML_BACKEND_DEVICE_TYPE_IGPU, ggml_backend_register,
    ggml_backend_vk_reg, ggml_log_level, ggml_log_set,
};

use crate::vulkan_loader;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    Integrated,
    Discrete,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Gpu {
    /// Its place among ggml's GPUs, which whisper.cpp's `gpu_device` counts.
    pub index: i32,
    pub name: String,
    kind: Kind,
    free_bytes: u64,
}

type Log = unsafe extern "C" fn(ggml_log_level, *const c_char, *mut c_void);

fn registered(log: Log) -> bool {
    static REGISTERED: OnceLock<bool> = OnceLock::new();
    *REGISTERED.get_or_init(|| {
        // SAFETY: `log` keeps nothing it is given.
        unsafe { ggml_log_set(Some(log), std::ptr::null_mut()) };
        // ggml lists the backends it finds on first use; without a loader that is not this one.
        // SAFETY: it takes no argument.
        unsafe { ggml_backend_dev_count() };
        if !vulkan_loader::open() {
            return false;
        }
        // SAFETY: the registry is a static table or null, and is registered once.
        unsafe {
            let registry = ggml_backend_vk_reg();
            if registry.is_null() {
                return false;
            }
            ggml_backend_register(registry);
        }
        true
    })
}

fn gpus(log: Log) -> Vec<Gpu> {
    if !registered(log) {
        return Vec::new();
    }
    let mut gpus = Vec::new();
    // SAFETY: ggml's devices live as long as the process, and their descriptions with them.
    unsafe {
        for at in 0..ggml_backend_dev_count() {
            let device = ggml_backend_dev_get(at);
            #[expect(
                non_upper_case_globals,
                reason = "names bindgen gives ggml's constants"
            )]
            let kind = match ggml_backend_dev_type(device) {
                ggml_backend_dev_type_GGML_BACKEND_DEVICE_TYPE_GPU => Kind::Discrete,
                ggml_backend_dev_type_GGML_BACKEND_DEVICE_TYPE_IGPU => Kind::Integrated,
                _ => continue,
            };
            let (mut free, mut total) = (0, 0);
            ggml_backend_dev_memory(device, &raw mut free, &raw mut total);
            gpus.push(Gpu {
                index: i32::try_from(gpus.len()).unwrap_or(i32::MAX),
                name: CStr::from_ptr(ggml_backend_dev_description(device))
                    .to_string_lossy()
                    .into_owned(),
                kind,
                free_bytes: free as u64,
            });
        }
    }
    gpus
}

fn best(gpus: Vec<Gpu>, needed_bytes: u64) -> Result<Gpu, String> {
    if gpus.is_empty() {
        return Err("no Vulkan GPU".to_owned());
    }
    let most_free = gpus.iter().map(|gpu| gpu.free_bytes).max().unwrap_or(0);
    gpus.into_iter()
        .filter(|gpu| gpu.free_bytes >= needed_bytes)
        .max_by_key(|gpu| (gpu.kind, gpu.free_bytes))
        .ok_or_else(|| {
            format!(
                "the model needs about {} MiB of GPU memory, and the most any GPU has free is {} MiB",
                needed_bytes >> 20,
                most_free >> 20
            )
        })
}

pub fn choose(needed_bytes: u64, log: Log) -> Result<Gpu, String> {
    best(gpus(log), needed_bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    const GIB: u64 = 1 << 30;

    fn gpu(index: i32, kind: Kind, free_bytes: u64) -> Gpu {
        Gpu {
            index,
            name: format!("GPU {index}"),
            kind,
            free_bytes,
        }
    }

    #[test]
    fn a_discrete_gpu_with_room_is_taken_before_an_integrated_one() {
        let gpus = vec![
            gpu(0, Kind::Integrated, 32 * GIB),
            gpu(1, Kind::Discrete, 2 * GIB),
            gpu(2, Kind::Discrete, 8 * GIB),
        ];
        let index = |needed| best(gpus.clone(), needed).map(|gpu| gpu.index);
        assert_eq!(index(GIB), Ok(2));
        assert_eq!(index(8 * GIB), Ok(2));
        assert_eq!(index(8 * GIB + 1), Ok(0));
    }

    #[test]
    fn a_model_no_gpu_has_room_for_stays_on_the_cpu() {
        let refused = best(vec![gpu(0, Kind::Discrete, 2 * GIB)], 3 * GIB).expect_err("refused");
        assert!(
            refused.contains("3072 MiB") && refused.contains("2048 MiB"),
            "{refused}"
        );
        assert_eq!(best(Vec::new(), 0), Err("no Vulkan GPU".to_owned()));
    }
}
