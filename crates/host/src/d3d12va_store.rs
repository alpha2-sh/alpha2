use std::path::{Path, PathBuf};

use serde_json::{Value, json};

const FOLDER: &str = "d3d12va-test-encodes";

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StoreKey {
    pub adapter: String,
    pub vendor_device: (u32, u32),
    pub driver: String,
    pub system: String,
    pub ffmpeg: String,
    pub host: String,
    pub codec: &'static str,
}

impl StoreKey {
    fn to_json(&self) -> Value {
        json!({
            "adapter": self.adapter,
            "vendor": self.vendor_device.0,
            "device": self.vendor_device.1,
            "driver": self.driver,
            "system": self.system,
            "ffmpeg": self.ffmpeg,
            "host": self.host,
            "codec": self.codec,
        })
    }

    fn file_stem(&self) -> String {
        format!(
            "{:04x}-{:04x}-{}-{}",
            self.vendor_device.0, self.vendor_device.1, self.codec, self.host
        )
    }
}

#[derive(Clone, Debug)]
pub struct Store {
    folder: PathBuf,
}

impl Store {
    pub fn under(cache: &Path) -> Option<Self> {
        let folder = cache.join(FOLDER);
        alpha2_os::create_private_directory(&folder).ok()?;
        Some(Self { folder })
    }

    fn entry(&self, key: &StoreKey) -> PathBuf {
        self.folder.join(format!("{}.json", key.file_stem()))
    }

    fn trial(&self, key: &StoreKey) -> PathBuf {
        self.folder.join(format!("{}.trial", key.file_stem()))
    }

    pub fn read(&self, key: &StoreKey) -> Option<Value> {
        if self.trial(key).exists() {
            return None;
        }
        let mut entry: Value =
            serde_json::from_slice(&std::fs::read(self.entry(key)).ok()?).ok()?;
        (entry["key"] == key.to_json()).then(|| entry["answer"].take())
    }

    pub fn record(&self, key: &StoreKey, answer: Option<&Value>) {
        let Some(answer) = answer else {
            self.remove(key);
            return;
        };
        let entry = json!({ "key": key.to_json(), "answer": answer }).to_string();
        let staged = self
            .folder
            .join(format!("{}.{}.tmp", key.file_stem(), std::process::id()));
        let stored =
            std::fs::write(&staged, entry).and_then(|()| std::fs::rename(&staged, self.entry(key)));
        match stored {
            Ok(()) => self.clear_trial(key),
            Err(_) => {
                let _ = std::fs::remove_file(&staged);
            }
        }
    }

    pub fn set_trial(&self, key: &StoreKey) {
        if std::fs::write(self.trial(key), "").is_err() {
            self.remove(key);
        }
    }

    pub fn clear_trial(&self, key: &StoreKey) {
        let _ = std::fs::remove_file(self.trial(key));
    }

    pub fn remove(&self, key: &StoreKey) {
        let _ = std::fs::remove_file(self.entry(key));
        self.clear_trial(key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key() -> StoreKey {
        StoreKey {
            adapter: "An adapter".to_owned(),
            vendor_device: (0x8086, 0x46a6),
            driver: "32.0.101.6078".to_owned(),
            system: "Windows 11".to_owned(),
            ffmpeg: "8.1.3".to_owned(),
            host: "1.2.3".to_owned(),
            codec: "hevc",
        }
    }

    fn store(name: &str) -> (Store, alpha2_test_support::ScratchDir) {
        let cache = alpha2_test_support::scratch_dir(name);
        (Store::under(&cache).expect("a folder"), cache)
    }

    #[test]
    fn a_stored_answer_is_used_for_the_same_adapter_driver_and_versions() {
        let (store, cache) = store("encode-store-key");
        let answer = json!({ "encoder": "hevc_d3d12va" });
        assert_eq!(store.read(&key()), None);
        store.record(&key(), Some(&answer));
        assert_eq!(store.read(&key()), Some(answer.clone()));
        let another_run = Store::under(&cache).expect("the same folder");
        assert_eq!(another_run.read(&key()), Some(answer));
        for other in [
            StoreKey {
                adapter: "Another adapter".to_owned(),
                ..key()
            },
            StoreKey {
                vendor_device: (0x8086, 0x46a7),
                ..key()
            },
            StoreKey {
                driver: "32.0.101.6079".to_owned(),
                ..key()
            },
            StoreKey {
                system: "Windows 12".to_owned(),
                ..key()
            },
            StoreKey {
                ffmpeg: "8.1.4".to_owned(),
                ..key()
            },
            StoreKey {
                host: "1.2.4".to_owned(),
                ..key()
            },
            StoreKey {
                codec: "h264",
                ..key()
            },
        ] {
            assert_eq!(store.read(&other), None, "{other:?}");
        }
        store.remove(&key());
        assert_eq!(store.read(&key()), None);
    }

    #[test]
    fn a_refusal_is_never_stored() {
        let (store, _cache) = store("encode-store-refusal");
        store.record(&key(), None);
        assert_eq!(store.read(&key()), None);
        store.record(&key(), Some(&json!({ "encoder": "hevc_d3d12va" })));
        store.record(&key(), None);
        assert_eq!(store.read(&key()), None);
    }

    #[test]
    fn an_entry_left_on_trial_is_not_used() {
        let (store, _cache) = store("encode-store-trial");
        let answer = json!({ "encoder": "hevc_d3d12va" });
        store.record(&key(), Some(&answer));
        store.set_trial(&key());
        assert_eq!(store.read(&key()), None);
        store.clear_trial(&key());
        assert_eq!(store.read(&key()), Some(answer.clone()));
        store.set_trial(&key());
        store.record(&key(), Some(&answer));
        assert_eq!(store.read(&key()), Some(answer));
    }

    #[test]
    fn an_unreadable_store_is_no_store() {
        let (store, cache) = store("encode-store-unreadable");
        std::fs::write(store.entry(&key()), "{\"key\":").expect("a torn entry");
        assert_eq!(store.read(&key()), None);
        store.record(&key(), Some(&json!({ "encoder": "hevc_d3d12va" })));
        assert!(store.read(&key()).is_some());
        let file = cache.join("a file");
        std::fs::write(&file, "").expect("a file");
        assert!(Store::under(&file).is_none());
    }
}
